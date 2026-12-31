//! The panels drawn over a live spectrum: the equaliser and Smooth.

use super::canvas::{Align, Canvas, Rgb};
use super::lcd;
use super::tube::Tube;
use super::view::*;
use super::{HEIGHT, WIDTH};
use crate::rack::Module;
use crate::eq;
use crate::fft::{Complex, Fft};
use crate::plugin::Kind as Plugin;
use crate::smooth as s;
use std::f64::consts::TAU;
use std::sync::atomic::Ordering::Relaxed;

pub(super) const PLOT: Rect = rect(24.0, 84.0, 868.0, 282.0);
const DISPLAY: Rect = rect(0.0, 48.0, WIDTH, 336.0);
const POINTS: usize = 290;
const FLOOR: f64 = -84.0;
/// How near the pointer must be to a point to take hold of it.
const REACH: f64 = 15.0;
const MARKS: [(f64, &str); 8] = [
    (50.0, "50"), (100.0, "100"), (200.0, "200"), (500.0, "500"), (1000.0, "1K"), (2000.0, "2K"), (5000.0, "5K"),
    (10000.0, "10K"),
];
const HUES: [Rgb; eq::BANDS] = [ACCENT, AMBER, CORAL, 0x8ab4ff, 0xc792ea, 0x9ccc65, 0xf48fb1, 0xffe082];

/// Spectra of what goes in and what comes out, at the display's points.
pub(super) struct Analyser {
    fft: Fft,
    window: Vec<f32>,
    ring: Vec<[f32; 2]>,
    at: usize,
    work: Vec<Complex>,
    pub level: [Vec<f32>; 2],
    pub quiet: u32,
}

impl Default for Analyser {
    fn default() -> Self {
        let n = 4096;
        Self {
            fft: Fft::new(n),
            window: (0..n).map(|i| (0.5 - 0.5 * (TAU * i as f64 / n as f64).cos()) as f32).collect(),
            ring: vec![[0.0; 2]; n],
            at: 0,
            work: vec![[0.0; 2]; n],
            level: [vec![-120.0; POINTS], vec![-120.0; POINTS]],
            quiet: u32::MAX,
        }
    }
}

fn hz(n: f64) -> f64 {
    20.0 * 1000f64.powf(n)
}

impl Analyser {
    fn update(&mut self, samples: impl Iterator<Item = [f32; 2]>, fs: f64) {
        let n = self.ring.len();
        let mut fresh = false;
        for s in samples {
            self.ring[self.at] = s;
            self.at = (self.at + 1) % n;
            fresh = true;
        }
        // Hosts hand over audio in blocks that can be longer than a frame.
        self.quiet = if fresh { 0 } else { self.quiet.saturating_add(1) };
        if fresh {
            for (i, w) in self.work.iter_mut().enumerate() {
                let x = self.ring[(self.at + i) % n];
                *w = [x[0] * self.window[i], x[1] * self.window[i]];
            }
            self.fft.forward(&mut self.work);
        } else if self.quiet < 20 {
            return;
        }
        let scale = (4.0 / n as f32).powi(2);
        // Input and output went in as the real and imaginary part; take them apart again.
        let power = |k: usize| {
            let (a, b) = (self.work[k], self.work[n - k]);
            let x = [a[0] + b[0], a[1] - b[1]];
            let y = [a[1] + b[1], b[0] - a[0]];
            [x, y].map(|v| (v[0] * v[0] + v[1] * v[1]) * 0.25 * scale)
        };
        let bin = |p: f64| (hz(p / (POINTS - 1) as f64) / fs * n as f64).clamp(1.0, (n / 2 - 2) as f64);
        for i in 0..POINTS {
            let mut now = [-120f32; 2];
            if fresh {
                let (lo, hi) = (bin(i as f64 - 0.5), bin(i as f64 + 0.5));
                let p = if hi - lo < 1.0 {
                    let (k, t) = (bin(i as f64) as usize, bin(i as f64).fract() as f32);
                    let (a, b) = (power(k), power(k + 1));
                    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
                } else {
                    (lo as usize..=hi as usize).map(power).fold([0.0; 2], |m, p| [p[0].max(m[0]), p[1].max(m[1])])
                };
                // Tilted by 3 dB per octave, so that music looks about level.
                let tilt = 3.0 * (hz(i as f64 / (POINTS - 1) as f64) / 1000.0).log2() as f32;
                now = p.map(|p| 10.0 * (p as f64 + 1e-12).log10() as f32 + tilt);
            }
            for (level, now) in self.level.iter_mut().zip(now) {
                let l = &mut level[i];
                *l += (now - *l) * if now > *l { 0.6 } else { 0.12 };
            }
        }
    }
}

/// Undo the screen's curvature: what is seen under the pointer, as 0..1 across and down the plot.
pub(super) fn on_plot(x: f64, y: f64) -> (f64, f64) {
    let (u, v) = Tube::undistort((x - PLOT.x) / PLOT.w, (y - PLOT.y) / PLOT.h);
    (u.clamp(0.0, 1.0), v.clamp(0.0, 1.0))
}

pub(super) fn eq_widgets(band: usize) -> Vec<Widget> {
    let b = band * eq::PER_BAND;
    let times = band * eq::PER_BAND_TIMES;
    let mut w = vec![
        widget(Module::Eq.delta().unwrap(), rect(780.0, 11.0, 80.0, 24.0), Kind::Toggle { label: "Delta", alert: true }),
        widget(eq::BYPASS, rect(868.0, 11.0, 80.0, 24.0), Kind::Toggle { label: "Bypass", alert: true }),
        widget(0, PLOT, Kind::Nodes),
        widget(0, rect(24.0, 398.0, 380.0, 24.0), Kind::Bands),
        widget(b + eq::ON, rect(420.0, 398.0, 70.0, 24.0), Kind::Toggle { label: "On", alert: false }),
        widget(b + eq::PLACE, rect(506.0, 398.0, 206.0, 24.0), Kind::Segments(eq::PLACES)),
        widget(b + eq::SHAPE, rect(24.0, 432.0, 688.0, 24.0), Kind::Segments(eq::SHAPES)),
        widget(eq::OUTPUT, rect(792.0, 464.0, 90.0, 118.0), Kind::Knob { label: "Output", tile: false }),
    ];
    for (i, (param, label)) in [
        (b + eq::FREQ, "Frequency"),
        (b + eq::GAIN, "Gain"),
        (b + eq::Q, "Q"),
        (b + eq::DYNAMIC, "Dynamic"),
        (b + eq::THRESHOLD, "Threshold"),
        (eq::ATTACK + times, "Attack"),
        (eq::RELEASE + times, "Release"),
    ]
    .into_iter()
    .enumerate()
    {
        let area = rect(30.0 + 97.0 * i as f64, 466.0, 90.0, 118.0);
        w.push(widget(param, area, Kind::Knob { label, tile: false }));
    }
    w
}

pub(super) fn smooth_widgets() -> Vec<Widget> {
    let mut w = vec![
        widget(s::BYPASS, rect(868.0, 11.0, 80.0, 24.0), Kind::Toggle { label: "Bypass", alert: true }),
        widget(s::REALTIME, rect(760.0, 11.0, 100.0, 24.0), Kind::Toggle { label: "Realtime", alert: false }),
        widget(0, PLOT, Kind::Edges),
        widget(s::DELTA, rect(504.0, 555.0, 428.0, 24.0), Kind::Toggle { label: "Hear what is removed", alert: true }),
    ];
    for (param, x, label) in [
        (s::ESS, 24.0, "De-ess"),
        (s::ESS_SENSE, 134.0, "Sensitivity"),
        (s::HARSH, 262.0, "Harshness"),
        (s::HARSH_SHARP, 372.0, "Sharpness"),
        (s::SPEED, 504.0, "Speed"),
        (s::MAX_CUT, 612.0, "Max cut"),
        (s::MIX, 720.0, "Mix"),
        (s::OUTPUT, 828.0, "Output"),
    ] {
        w.push(widget(param, rect(x, 420.0, 96.0, 118.0), Kind::Knob { label, tile: false }));
    }
    w
}

impl View {
    /// The band whose point is under the pointer.
    pub(super) fn node_at(&self, x: f64, y: f64) -> Option<usize> {
        let (u, v) = on_plot(x, y);
        let far = |b: usize| {
            let (nu, nv) = self.node(b);
            ((u - nu) * PLOT.w).hypot((v - nv) * PLOT.h)
        };
        (0..eq::BANDS)
            .filter(|b| self.shared.on(b * eq::PER_BAND + eq::ON) && far(*b) < REACH)
            .min_by(|a, b| far(*a).total_cmp(&far(*b)))
    }
    fn node(&self, band: usize) -> (f64, f64) {
        let b = band * eq::PER_BAND;
        let gain = if eq::has_gain(self.shared.get(b + eq::SHAPE) as usize) { self.shared.get(b + eq::GAIN) } else { 0.5 };
        (self.shared.get(b + eq::FREQ), 1.0 - gain)
    }
    pub(super) fn select(&mut self, band: usize) {
        self.band = band;
        self.widgets = eq_widgets(band);
        self.dirty = true;
    }
    /// Double-click on the display: remove the point there, or add one.
    pub(super) fn toggle_node(&mut self, x: f64, y: f64) {
        if let Some(b) = self.node_at(x, y) {
            self.shared.set_once(b * eq::PER_BAND + eq::ON, 0.0);
            return;
        }
        let free = |b: &usize| !self.shared.on(b * eq::PER_BAND + eq::ON);
        let Some(band) = (0..eq::BANDS).find(free) else { return };
        let (u, v) = on_plot(x, y);
        let b = band * eq::PER_BAND;
        let times = band * eq::PER_BAND_TIMES;
        for i in [b + eq::SHAPE, b + eq::Q, b + eq::PLACE, b + eq::DYNAMIC, b + eq::THRESHOLD, eq::ATTACK + times, eq::RELEASE + times] {
            self.shared.set_once(i, self.shared.defs[i].host_default());
        }
        for (i, value) in [(eq::FREQ, u), (eq::GAIN, 1.0 - v), (eq::ON, 1.0)] {
            self.shared.set_once(b + i, value);
        }
        self.select(band);
    }
    /// The range edge to move: de-ess in the upper half of the display, harshness in the lower.
    pub(super) fn edge_at(&self, x: f64, y: f64) -> usize {
        let (u, v) = on_plot(x, y);
        let (lo, hi) = if v < 0.5 { (s::ESS_LOW, s::ESS_HIGH) } else { (s::HARSH_LOW, s::HARSH_HIGH) };
        let (a, b) = (self.shared.get(lo), self.shared.get(hi));
        if (a - b).abs() < 0.002 {
            return if u < a { lo } else { hi };
        }
        if (u - a).abs() <= (u - b).abs() { lo } else { hi }
    }

    pub(super) fn draw_spectral(&mut self, c: &Canvas, everything: bool) -> Option<(f64, f64)> {
        let fs = self.shared.sample_rate.load(Relaxed) as f64;
        let mut analyser = std::mem::take(&mut self.analyser).unwrap_or_default();
        analyser.update(std::iter::from_fn(|| self.shared.scope.pop()), fs);
        let resting = analyser.quiet > 100;
        self.analyser = Some(analyser);
        self.follow_columns();
        self.check_version(everything);
        if self.dirty {
            self.dirty = false;
            self.draw_spectral_panel(c);
            self.draw_spectral_display(c, fs);
            return Some((0.0, HEIGHT));
        }
        if resting {
            return None;
        }
        self.draw_spectral_display(c, fs);
        Some((DISPLAY.y, DISPLAY.y + DISPLAY.h))
    }

    fn draw_spectral_panel(&self, c: &Canvas) {
        if self.plugin == Plugin::Eq {
            draw_frame(c, WIDTH, HEIGHT, "DOPE", "EQ");
            card(c, rect(12.0, 386.0, 712.0, 206.0), "");
            card(c, rect(732.0, 386.0, 216.0, 206.0), "Points");
            c.color(LABEL);
            for (i, line) in ["Double-click: add or remove", "Wheel: change Q"].iter().enumerate() {
                c.text(744.0, 426.0 + 17.0 * i as f64, 12.0, false, Align::Left, line);
            }
        } else {
            draw_frame(c, WIDTH, HEIGHT, "DOPE", "SMOOTH");
            let realtime = self.shared.on(s::REALTIME);
            let fs = self.shared.sample_rate.load(Relaxed) as f64;
            let delay = if realtime { 0.0 } else { s::frame(fs) as f64 / fs * 1000.0 };
            c.color(LABEL);
            c.text(748.0, 27.0, 11.5, false, Align::Right, &format!("{delay:.0} ms delay"));
            card(c, rect(12.0, 386.0, 230.0, 206.0), "Sibilance");
            card(c, rect(250.0, 386.0, 230.0, 206.0), "Harsh peaks");
            card(c, rect(488.0, 386.0, 460.0, 206.0), "Everything");
            for (x, lo, hi, color) in
                [(127.0, s::ESS_LOW, s::ESS_HIGH, AMBER), (365.0, s::HARSH_LOW, s::HARSH_HIGH, CORAL)]
            {
                let show = |i: usize| self.shared.defs[i].format(self.shared.get(i));
                c.color(color);
                c.text(x, 571.0, 12.0, false, Align::Center, &format!("{} \u{2013} {}", show(lo), show(hi)));
            }
        }
        self.draw_widgets(c);
    }

    pub(super) fn draw_bands(&self, c: &Canvas, area: Rect) {
        let each = area.w / eq::BANDS as f64;
        for (b, &hue) in HUES.iter().enumerate() {
            let a = rect(area.x + each * b as f64 + 2.0, area.y, each - 4.0, area.h);
            let on = self.shared.on(b * eq::PER_BAND + eq::ON);
            c.color_a(if on { hue } else { TRACK }, if on { 0.25 } else { 1.0 });
            c.rounded(a.x + 0.5, a.y + 0.5, a.w - 1.0, a.h - 1.0, 4.0);
            c.fill();
            c.color(if b == self.band { TEXT } else if on { hue } else { BORDER });
            c.rounded(a.x + 0.5, a.y + 0.5, a.w - 1.0, a.h - 1.0, 4.0);
            c.stroke(if b == self.band { 1.6 } else { 1.0 });
            c.color(if on { hue } else { LABEL });
            c.text(a.x + a.w / 2.0, a.y + 16.0, 12.0, true, Align::Center, &(b + 1).to_string());
        }
    }

    fn draw_spectral_display(&self, c: &Canvas, fs: f64) {
        c.color(BACK);
        c.rect(DISPLAY.x, DISPLAY.y, DISPLAY.w, DISPLAY.h);
        c.fill();
        let is_eq = self.plugin == Plugin::Eq;
        card(c, rect(12.0, 54.0, 936.0, 324.0), if is_eq { "Response" } else { "Spectrum" });
        let legend: &[(f64, Rgb, &str)] = if is_eq {
            &[(780.0, SLATE, "IN"), (820.0, ACCENT, "OUT")]
        } else {
            &[(560.0, SLATE, "IN"), (600.0, ACCENT, "OUT"), (646.0, AMBER, "SIBILANCE"), (730.0, CORAL, "HARSH"), (794.0, TEXT, "REDUCTION")]
        };
        for &(x, color, name) in legend {
            c.color(color);
            c.rounded(x, 68.0, 9.0, 3.0, 1.5);
            c.fill();
            c.color(LABEL);
            c.text(x + 13.0, 73.0, 10.5, false, Align::Left, name);
        }
        let p = PLOT;
        c.clipped(p.x, p.y, p.w, p.h, || {
            c.color(SCREEN);
            c.rect(p.x, p.y, p.w, p.h);
            c.fill();
            let mark = |f: f64| p.x + (f / 20.0).ln() / 1000f64.ln() * p.w;
            c.color(GRID);
            for (f, _) in MARKS {
                c.line(mark(f), p.y, mark(f), p.y + p.h, 1.0);
            }
            self.draw_levels(c);
            c.color(LABEL);
            for (f, name) in MARKS {
                c.text(mark(f) + 4.0, p.y + p.h - 10.0, 10.5, false, Align::Left, name);
            }
            if is_eq {
                self.draw_response(c, fs);
            } else {
                self.draw_reduction(c);
            }
        });
        self.tubes[0].borrow_mut().apply(c, p.x, p.y, p.w, p.h);

        let level = self.meters.output as f64;
        let heat = |t: f64| if t > 0.96 { CORAL } else if t > 0.78 { AMBER } else { ACCENT };
        let part = |d: f64| ((d + 80.0) / 80.0).clamp(0.0, 1.0);
        let hold = self.holds[1].0;
        lcd::bar(c, 904.0, 98.0, 32.0, 248.0, 0.0, part(level), (hold > -80.0).then(|| part(hold)), heat);
        c.color(TEXT);
        let text = if hold <= -80.0 { "\u{2013}".into() } else { format!("{:.0}", hold + 0.0) };
        c.text(920.0, 88.0, 12.5, true, Align::Center, &text);
        c.color(LABEL);
        c.text(920.0, 363.0, 10.5, false, Align::Center, "OUT");
    }

    fn draw_levels(&self, c: &Canvas) {
        let Some(a) = &self.analyser else { return };
        let p = PLOT;
        let x = |i: usize| p.x + i as f64 / (POINTS - 1) as f64 * p.w;
        let y = |d: f32| p.y + (d as f64 / FLOOR).clamp(-0.05, 1.05) * p.h;
        let trace = |k: usize| a.level[k].iter().enumerate().map(move |(i, &d)| (x(i), y(d)));
        let bottom = p.y + p.h;
        let area = |k: usize| std::iter::once((p.x, bottom)).chain(trace(k)).chain(std::iter::once((p.x + p.w, bottom)));
        c.polyline(area(0));
        c.color_a(SLATE, 0.45);
        c.fill();
        c.polyline(area(1));
        c.gradient(p.y, bottom, (ACCENT, 0.55), (ACCENT, 0.12));
        c.fill();
        c.polyline(trace(1));
        c.color_a(ACCENT, 0.6);
        c.stroke(1.0);
    }

    fn draw_response(&self, c: &Canvas, fs: f64) {
        let p = PLOT;
        let zero = p.y + p.h / 2.0;
        let scale = p.h / 2.0 / eq::MAX_GAIN;
        for d in [-12.0, -6.0, 0.0, 6.0, 12.0] {
            c.color(if d == 0.0 { SLATE } else { GRID });
            c.line(p.x, zero - d * scale, p.x + p.w, zero - d * scale, 1.0);
            c.color(SLATE);
            c.text(p.x + p.w - 14.0, zero - d * scale - 4.0, 10.5, false, Align::Right, &format!("{d:+.0}"));
        }
        let x = |i: usize| p.x + i as f64 / (POINTS - 1) as f64 * p.w;
        let y = |d: f64| (zero - d * scale).clamp(p.y - 10.0, p.y + p.h + 10.0);
        let mut total = vec![0f64; POINTS];
        let mut any = false;
        for (b, &hue) in HUES.iter().enumerate() {
            let at = b * eq::PER_BAND;
            if !self.shared.on(at + eq::ON) {
                continue;
            }
            any = true;
            let v = |i: usize| self.shared.plain(at + i);
            let shape = v(eq::SHAPE) as usize;
            let curve = |gain: f64| {
                let (sections, n) = eq::sections(shape, v(eq::FREQ), gain, v(eq::Q), fs);
                (0..POINTS)
                    .map(|i| eq::magnitude_db(&sections[..n], hz(i as f64 / (POINTS - 1) as f64), fs))
                    .collect::<Vec<f64>>()
            };
            let moved = f32::from_bits(self.shared.curve[b].load(Relaxed)) as f64;
            let moves = v(eq::DYNAMIC) != 0.0 && eq::has_gain(shape);
            let now = curve(v(eq::GAIN) + if moves { moved } else { 0.0 });
            total.iter_mut().zip(&now).for_each(|(t, d)| *t += d);
            let ends = |x: f64| std::iter::once((x, zero));
            c.polyline(ends(p.x).chain(now.iter().enumerate().map(|(i, &d)| (x(i), y(d)))).chain(ends(p.x + p.w)));
            c.color_a(hue, if b == self.band { 0.3 } else { 0.13 });
            c.fill();
            if moves {
                // Where the band goes at full tilt
                let far = curve(v(eq::GAIN) + v(eq::DYNAMIC));
                c.polyline(far.iter().enumerate().map(|(i, &d)| (x(i), y(d))));
                c.color_a(hue, 0.7);
                c.dash(&[3.0, 5.0]);
                c.stroke(1.2);
                c.dash(&[]);
            }
        }
        c.polyline(total.iter().enumerate().map(|(i, &d)| (x(i), y(d))));
        c.color(TEXT);
        c.stroke(2.2);
        for (b, &hue) in HUES.iter().enumerate() {
            if self.shared.on(b * eq::PER_BAND + eq::ON) {
                let (u, v) = self.node(b);
                let (nx, ny) = (p.x + u * p.w, p.y + v * p.h);
                c.color(if b == self.band { TEXT } else { SCREEN });
                c.circle(nx, ny, 10.0);
                c.fill();
                c.color(hue);
                c.circle(nx, ny, 8.0);
                c.fill();
                c.color(SCREEN);
                c.text(nx, ny + 4.0, 11.5, true, Align::Center, &(b + 1).to_string());
            }
        }
        if !any {
            c.color(ACCENT);
            c.text(p.x + p.w / 2.0, zero - 30.0, 16.0, false, Align::Center, "DOUBLE-CLICK TO ADD A BAND");
        }
    }

    fn draw_reduction(&self, c: &Canvas) {
        let p = PLOT;
        let at = |i: usize| p.x + self.shared.get(i) * p.w;
        for (lo, hi, color, y) in [
            (s::ESS_LOW, s::ESS_HIGH, AMBER, p.y + p.h * 0.36),
            (s::HARSH_LOW, s::HARSH_HIGH, CORAL, p.y + p.h * 0.66),
        ] {
            let (a, b) = (at(lo).min(at(hi)), at(lo).max(at(hi)));
            c.color_a(color, 0.06);
            c.rect(a, p.y, b - a, p.h);
            c.fill();
            c.color_a(color, 0.7);
            c.line(a, y, b, y, 1.4);
            for x in [a, b] {
                c.color_a(color, 0.35);
                c.line(x, p.y, x, p.y + p.h, 1.0);
                c.color(color);
                c.circle(x, y, 6.0);
                c.fill();
            }
        }
        // Reduction hangs from the top, 24 dB over the upper half.
        let zero = p.y + 14.0;
        let points = || {
            (0..s::POINTS).map(|i| {
                let d = f32::from_bits(self.shared.curve[i].load(Relaxed)) as f64;
                (p.x + i as f64 / (s::POINTS - 1) as f64 * p.w, zero - d / 24.0 * p.h * 0.5)
            })
        };
        c.polyline(std::iter::once((p.x, zero)).chain(points()).chain(std::iter::once((p.x + p.w, zero))));
        c.color_a(TEXT, 0.22);
        c.fill();
        c.polyline(points());
        c.color(TEXT);
        c.stroke(1.8);
    }
}
