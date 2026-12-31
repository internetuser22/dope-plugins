//! CRT effect applied to a finished region of the canvas: curvature, glow, colour fringing,
//! scanlines, shadow mask and vignette. Everything that does not depend on the picture is
//! worked out once per size.

use super::cairo::Canvas;

const CURVE: f32 = 0.10;
const SCAN: f32 = 0.30;
const MASK: f32 = 0.16;
const GLOW: f32 = 1.15;
const VIGNETTE: f32 = 0.5;
const FRINGE: f32 = 0.9;
/// The glow is computed at a quarter of the resolution.
const CELL: usize = 4;

#[derive(Default)]
pub struct Tube {
    w: usize,
    h: usize,
    /// Where each output pixel looks in the picture (x, y, fringe offset), and how bright it is.
    map: Vec<[f32; 3]>,
    gain: Vec<[f32; 3]>,
    glass: Vec<f32>,
    source: Vec<u32>,
    glow: Vec<[f32; 3]>,
    temp: Vec<[f32; 3]>,
}

fn rgb(p: u32) -> [f32; 3] {
    [(p >> 16 & 255) as f32, (p >> 8 & 255) as f32, (p & 255) as f32]
}

impl Tube {
    /// Where on the undistorted picture a point of the screen lies; both 0..1.
    pub fn undistort(x: f64, y: f64) -> (f64, f64) {
        let (u, v) = (x * 2.0 - 1.0, y * 2.0 - 1.0);
        let c = CURVE as f64;
        let bend = |a: f64, b: f64| a + a * (b * c) * (b * c) * 4.0;
        (bend(u, v) * 0.5 + 0.5, bend(v, u) * 0.5 + 0.5)
    }

    fn resize(&mut self, w: usize, h: usize, scale: f64) {
        (self.w, self.h) = (w, h);
        self.map.clear();
        self.gain.clear();
        self.glass.clear();
        let period = 3.0 * scale.max(1.0) as f32;
        for y in 0..h {
            for x in 0..w {
                let (u, v) = ((x as f32 + 0.5) / w as f32 * 2.0 - 1.0, (y as f32 + 0.5) / h as f32 * 2.0 - 1.0);
                let (a, b) = (v.abs() * CURVE, u.abs() * CURVE);
                let (px, py) = (u + u * a * a * 4.0, v + v * b * b * 4.0);
                // Rounded screen edge
                let r = 0.07;
                let (qx, qy) = ((px.abs() - (1.0 - r)).max(0.0), (py.abs() - (1.0 - r)).max(0.0));
                let edge = ((r - qx.hypot(qy)) * 14.0).clamp(0.0, 1.0);
                let (sx, sy) = (px * 0.5 + 0.5, py * 0.5 + 0.5);
                let fringe = FRINGE * scale as f32 * (0.4 + (sx - 0.5).hypot(sy - 0.5) * 1.6);
                self.map.push([sx * w as f32 - 0.5, sy * h as f32 - 0.5, fringe]);
                let scan = 0.5 + 0.5 * (sy * h as f32 / period * std::f32::consts::TAU).sin();
                let vignette = (16.0 * sx * sy * (1.0 - sx) * (1.0 - sy)).max(0.0).powf(0.25);
                let k = edge
                    * (1.0 - SCAN * (1.0 - scan))
                    * (1.0 + SCAN * 0.4)
                    * (1.0 + (vignette - 1.0) * VIGNETTE);
                let phase = (x as f64 / scale.max(1.0)) as usize % 3;
                self.gain.push(std::array::from_fn(|c| if c == phase { k } else { k * (1.0 - 0.2 * MASK / 0.2) }));
                // A soft reflection near the top left of the glass
                let (gx, gy) = (sx - 0.3, sy - 0.2);
                self.glass.push(9.0 * (-(gx * gx + gy * gy) * 9.0).exp() * edge);
            }
        }
        let cells = w.div_ceil(CELL) * h.div_ceil(CELL);
        self.source = vec![0; w * h];
        self.glow = vec![[0.0; 3]; cells];
        self.temp = vec![[0.0; 3]; cells];
    }

    fn blur(&mut self, gw: usize, gh: usize) {
        for _ in 0..2 {
            for y in 0..gh {
                for x in 0..gw {
                    let row = y * gw;
                    let (a, b, c) = (self.glow[row + x.max(1) - 1], self.glow[row + x], self.glow[row + (x + 1).min(gw - 1)]);
                    self.temp[row + x] = std::array::from_fn(|i| (a[i] + b[i] + c[i]) / 3.0);
                }
            }
            for y in 0..gh {
                let (up, down) = ((y.max(1) - 1) * gw, (y + 1).min(gh - 1) * gw);
                for x in 0..gw {
                    let (a, b, c) = (self.temp[up + x], self.temp[y * gw + x], self.temp[down + x]);
                    self.glow[y * gw + x] = std::array::from_fn(|i| (a[i] + b[i] + c[i]) / 3.0);
                }
            }
        }
    }

    /// Run the effect over a rectangle given in logical coordinates.
    pub fn apply(&mut self, canvas: &Canvas, x: f64, y: f64, w: f64, h: f64) {
        let s = canvas.scale;
        let (cw, ch) = canvas.size;
        let y = y + canvas.origin();
        let (x0, y0) = ((x * s).round() as usize, (y * s).round() as usize);
        let w = ((w * s).round() as usize).min((cw as usize).saturating_sub(x0));
        let h = ((h * s).round() as usize).min((ch as usize).saturating_sub(y0));
        if w < 2 * CELL || h < 2 * CELL {
            return;
        }
        if (w, h) != (self.w, self.h) {
            self.resize(w, h, s);
        }
        let (data, stride) = canvas.pixels();
        let stride = stride as usize / 4;
        // SAFETY: the region was clamped to the surface, whose rows are `stride` pixels apart and
        // 4-byte aligned; nothing else touches it until we return.
        let pixels = unsafe { std::slice::from_raw_parts_mut(data as *mut u32, stride * ch as usize) };
        for (row, out) in self.source.chunks_exact_mut(w).enumerate() {
            let start = (y0 + row) * stride + x0;
            out.copy_from_slice(&pixels[start..start + w]);
        }

        let (gw, gh) = (w.div_ceil(CELL), h.div_ceil(CELL));
        self.glow.fill([0.0; 3]);
        for (y, row) in self.source.chunks_exact(w).enumerate() {
            let cells = &mut self.glow[y / CELL * gw..][..gw];
            for (x, &p) in row.iter().enumerate() {
                let c = rgb(p);
                let g = &mut cells[x / CELL];
                for i in 0..3 {
                    g[i] += c[i] * (1.0 / (CELL * CELL) as f32);
                }
            }
        }
        self.blur(gw, gh);

        let (mx, my) = ((w - 1) as f32, (h - 1) as f32);
        for y in 0..h {
            let line = &mut pixels[(y0 + y) * stride + x0..][..w];
            for (x, out) in line.iter_mut().enumerate() {
                let i = y * w + x;
                let gain = self.gain[i];
                if gain[0] == 0.0 {
                    *out = 0x07090b;
                    continue;
                }
                let [sx, sy, fringe] = self.map[i];
                let sy = sy.clamp(0.0, my);
                let (r0, fy) = (sy as usize, sy.fract());
                let r1 = (r0 + 1).min(h - 1);
                let sample = |at: f32, shift: u32| {
                    let at = at.clamp(0.0, mx);
                    let (c0, fx) = (at as usize, at.fract());
                    let c1 = (c0 + 1).min(w - 1);
                    let p = |r: usize, c: usize| (self.source[r * w + c] >> shift & 255) as f32;
                    let top = p(r0, c0) + (p(r0, c1) - p(r0, c0)) * fx;
                    let bottom = p(r1, c0) + (p(r1, c1) - p(r1, c0)) * fx;
                    top + (bottom - top) * fy
                };
                let color = [sample(sx + fringe, 16), sample(sx, 8), sample(sx - fringe, 0)];
                // Glow, interpolated between cells
                let gx = (sx / CELL as f32 - 0.5).clamp(0.0, (gw - 1) as f32);
                let gy = (sy / CELL as f32 - 0.5).clamp(0.0, (gh - 1) as f32);
                let (g0, g1) = (gx as usize, (gx as usize + 1).min(gw - 1));
                let (h0, h1) = (gy as usize * gw, (gy as usize + 1).min(gh - 1) * gw);
                let (a, b, c, d) = (self.glow[h0 + g0], self.glow[h0 + g1], self.glow[h1 + g0], self.glow[h1 + g1]);
                let mut packed = 0u32;
                for k in 0..3 {
                    let top = a[k] + (b[k] - a[k]) * gx.fract();
                    let bottom = c[k] + (d[k] - c[k]) * gx.fract();
                    let glow = (top + (bottom - top) * gy.fract() - 18.0).max(0.0) * GLOW;
                    let v = (color[k] + glow) * gain[k] + self.glass[i];
                    packed = packed << 8 | v.min(255.0) as u32;
                }
                *out = packed;
            }
        }
        canvas.touched();
    }
}
