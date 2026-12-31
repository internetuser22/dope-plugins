//! Spectral de-esser and harshness remover.
//!
//! Works on overlapping spectra. *De-ess* turns the sibilant range down while it dominates the
//! voice; *Harshness* turns down narrow peaks that stick out of their surroundings. Only what is
//! to be removed goes through the transform, so untouched sound passes bit for bit.
//!
//! *Realtime* adds no latency at all: it removes with minimum-phase filters instead. Harsh peaks
//! are found in the same way, slightly late. An "s" cannot wait for a spectrum, so sibilance has a
//! detector of its own there that compares the two ranges on every sample.

use crate::dsp::{lin, pole, Delay, History, Smooth, Svf, SvfCoef, Telemetry, BUTTER4_Q};
use crate::fft::{Complex, Fft};
use crate::params::{choice, d, structural, Curve, Def, Unit, Values, ONOFF};
use std::f64::consts::TAU;

pub const ESS: usize = 0;
pub const ESS_SENSE: usize = 1;
pub const ESS_LOW: usize = 2;
pub const ESS_HIGH: usize = 3;
pub const HARSH: usize = 4;
pub const HARSH_SHARP: usize = 5;
pub const HARSH_LOW: usize = 6;
pub const HARSH_HIGH: usize = 7;
pub const SPEED: usize = 8;
pub const MAX_CUT: usize = 9;
pub const DELTA: usize = 10;
pub const MIX: usize = 11;
pub const OUTPUT: usize = 12;
pub const BYPASS: usize = 13;
pub const REALTIME: usize = 14;

pub static DEFS: [Def; 15] = [
    d("De-ess", "De-ess", 0.0, 100.0, 50.0, Curve::Linear, Unit::Percent),
    d("De-ess Sensitivity", "De-ess", 0.0, 100.0, 50.0, Curve::Linear, Unit::Percent),
    d("De-ess From", "De-ess", 20.0, 20000.0, 4500.0, Curve::Log, Unit::Hz),
    d("De-ess To", "De-ess", 20.0, 20000.0, 13000.0, Curve::Log, Unit::Hz),
    d("Harshness", "Harshness", 0.0, 100.0, 40.0, Curve::Linear, Unit::Percent),
    d("Harshness Sharpness", "Harshness", 0.0, 100.0, 50.0, Curve::Linear, Unit::Percent),
    d("Harshness From", "Harshness", 20.0, 20000.0, 1500.0, Curve::Log, Unit::Hz),
    d("Harshness To", "Harshness", 20.0, 20000.0, 10000.0, Curve::Log, Unit::Hz),
    d("Speed", "Global", 0.0, 100.0, 50.0, Curve::Linear, Unit::Percent),
    d("Max Cut", "Global", 0.0, 24.0, 12.0, Curve::Linear, Unit::Db),
    choice("Hear Removed", "Output", ONOFF, 0.0),
    d("Mix", "Output", 0.0, 100.0, 100.0, Curve::Linear, Unit::Percent),
    d("Output", "Output", -24.0, 24.0, 0.0, Curve::Linear, Unit::SignedDb),
    choice("Bypass", "Output", ONOFF, 0.0),
    structural(choice("Realtime", "Global", ONOFF, 0.0)),
];

/// Points of the reduction curve handed to the display, evenly spaced from 20 Hz to 20 kHz.
pub const POINTS: usize = 128;
const OVERLAP: usize = 4;
/// Realtime looks twice as often, to notice things sooner.
const REALTIME_OVERLAP: usize = 8;

/// About 21 ms at any common rate.
pub fn frame(sample_rate: f64) -> usize {
    1024usize << ((sample_rate / 50000.0).log2().ceil().clamp(0.0, 3.0) as usize)
}

/// Sum of products in lanes, which the compiler can turn into vector instructions.
pub(crate) fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut lanes = [0f32; 8];
    for (x, y) in a.chunks_exact(8).zip(b.chunks_exact(8)) {
        for i in 0..8 {
            lanes[i] += x[i] * y[i];
        }
    }
    lanes.iter().sum()
}

/// The zero-latency filter: what it adds to the input, gliding from one design to the next.
struct Follower {
    now: Vec<f32>,
    next: Vec<f32>,
    idle: [bool; 2],
    past: [History; 2],
}

impl Follower {
    fn new(taps: usize) -> Self {
        Self {
            now: vec![0.0; taps],
            next: vec![0.0; taps],
            idle: [true; 2],
            past: [History::new(taps), History::new(taps)],
        }
    }
    fn reset(&mut self) {
        self.now.fill(0.0);
        self.next.fill(0.0);
        self.idle = [true; 2];
        self.past.iter_mut().for_each(History::clear);
    }
    /// `t` runs from 0 to 1 between designs.
    fn tick(&mut self, x: [f32; 2], t: f32, wanted: bool) -> [f32; 2] {
        std::array::from_fn(|c| {
            self.past[c].push(x[c]);
            if !wanted {
                return 0.0;
            }
            let past = self.past[c].recent();
            let part = |taps: &[f32], idle: bool| if idle { 0.0 } else { dot(taps, past) };
            part(&self.now, self.idle[0]) * (1.0 - t) + part(&self.next, self.idle[1]) * t
        })
    }
    /// Stay with the latest design.
    fn settle(&mut self) {
        self.now.copy_from_slice(&self.next);
        self.idle[0] = self.idle[1];
    }
    /// Make a minimum-phase filter from natural-log gains, given as the real part of a full spectrum.
    fn design(&mut self, fft: &Fft, work: &mut [Complex], active: bool) {
        std::mem::swap(&mut self.now, &mut self.next);
        self.idle = [self.idle[1], !active];
        if !active {
            return;
        }
        let (n, scale) = (work.len(), 1.0 / work.len() as f32);
        // Folding the cepstrum onto its causal half gives the phase that belongs to the gains.
        fft.inverse(work);
        for (i, w) in work.iter_mut().enumerate() {
            let fold = if i == 0 || i == n / 2 { 1.0 } else if i < n / 2 { 2.0 } else { 0.0 };
            *w = [w[0] * scale * fold, 0.0];
        }
        fft.forward(work);
        for w in work.iter_mut() {
            let (size, (sin, cos)) = (w[0].exp(), w[1].sin_cos());
            *w = [size * cos, size * sin];
        }
        fft.inverse(work);
        let taps = self.next.len();
        for (i, h) in self.next.iter_mut().enumerate() {
            let tail = ((i as f32 / taps as f32 - 0.5) * 2.0).max(0.0);
            *h = work[i][0] * scale * (1.0 - tail * tail);
        }
        self.next[0] -= 1.0;
    }
}

/// Sibilance without latency: a fixed cut of the whole range, faded in and out sample by sample.
struct Fast {
    cut: Follower,
    stale: bool,
    /// Bottom and top of the sibilant range, then bottom and top of the voice's body.
    coefs: [[SvfCoef; 2]; 4],
    states: [[[Svf; 2]; 4]; 2],
    high: f32,
    body: f32,
    speeds: [f32; 4],
    /// Current reduction in dB.
    now: f32,
    release: f32,
}

impl Fast {
    fn new(taps: usize, fs: f64) -> Self {
        Self {
            cut: Follower::new(taps),
            stale: true,
            coefs: Default::default(),
            states: Default::default(),
            high: 0.0,
            body: 0.0,
            // Sibilance up and down, body up and down
            speeds: [pole(0.7, fs), pole(4.0, fs), pole(2.0, fs), pole(8.0, fs)],
            now: 0.0,
            release: 1.0,
        }
    }
    fn reset(&mut self) {
        self.cut.reset();
        self.stale = true;
        self.states = Default::default();
        (self.high, self.body, self.now) = (0.0, 0.0, 0.0);
    }
    fn tune(&mut self, low: f64, high: f64, fs: f64) {
        self.coefs = [low, high, 200.0f64.min(low * 0.3), low * 0.6].map(|f| BUTTER4_Q.map(|q| SvfCoef::new(f, q, fs)));
        self.stale = true;
    }
    /// The reduction wanted now, in dB, never more than `full`.
    fn listen(&mut self, x: [f32; 2], sense: f32, full: f32, attack: f32) {
        let (mut high, mut body) = (0f32, 0f32);
        for c in 0..2 {
            let mut through = |filter: usize, x: f64, top: bool| {
                let stages = self.states[c][filter].iter_mut().zip(&self.coefs[filter]);
                stages.fold(x, |x, (s, co)| { let (low, high) = s.run(co, x); if top { low } else { high } })
            };
            let s = through(0, x[c] as f64, false);
            let s = through(1, s, true) as f32;
            let b = through(2, x[c] as f64, false);
            let b = through(3, b, true) as f32;
            high += s * s;
            body += b * b;
        }
        let [su, sd, bu, bd] = self.speeds;
        self.high += (high - self.high) * if high > self.high { su } else { sd };
        self.body += (body - self.body) * if body > self.body { bu } else { bd };
        let goal = if self.high > 1e-6 && full > 0.0 {
            let ratio = 10.0 * ((self.high as f64 + 1e-12) / (self.body as f64 + 1e-12)).log10() as f32;
            let t = ((ratio - sense) / 9.0).clamp(0.0, 1.0);
            full * t * t * (3.0 - 2.0 * t)
        } else {
            0.0
        };
        self.now += (goal - self.now) * if goal > self.now { attack } else { self.release };
        if self.now < 1e-3 {
            self.now = 0.0;
        }
    }
}

#[derive(Default)]
struct Settings {
    ess: f32,
    sense: f32,
    harsh: f32,
    margin: f32,
    max_cut: f32,
    attack: f32,
    release: f32,
    /// Smoothing of the measured spectrum as it falls.
    settle: f32,
}

pub struct Smoother {
    fs: f64,
    n: usize,
    hop: usize,
    follower: Option<Follower>,
    fast: Option<Fast>,
    fast_attack: f32,
    /// Turns a transform into power, a full-scale sine reading about 1.
    scale: f64,
    fft: Fft,
    window: Vec<f32>,
    ring: Vec<Complex>,
    at: usize,
    filled: usize,
    work: Vec<Complex>,
    tail: Vec<Complex>,
    ready: Vec<Complex>,
    settings: Settings,
    /// Per bin, 0..1: how much each section applies.
    ess_range: Vec<f32>,
    harsh_range: Vec<f32>,
    ranges: [f64; 5],
    /// Per bin: narrow and wide neighbourhoods, as index ranges into `sums`.
    near: Vec<[u32; 2]>,
    wide: Vec<[u32; 2]>,
    tilt: Vec<f64>,
    power: Vec<f64>,
    sums: Vec<f64>,
    cut: Vec<f32>,
    deepest: f32,
    glide: f32,
    mix: Smooth,
    output: Smooth,
    delta: Smooth,
    bypass: Smooth,
    delay: Delay,
}

impl Smoother {
    pub fn new(fs: f64, host: &Values) -> Self {
        let n = frame(fs);
        let half = n / 2;
        let realtime = host[REALTIME] > 0.5;
        let hop = n / if realtime { REALTIME_OVERLAP } else { OVERLAP };
        let window: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f64 / n as f64;
                if realtime {
                    // Leaning towards the newest samples
                    let t = if t < 0.8 { t / 1.6 } else { 0.5 + (t - 0.8) / 0.4 };
                    (0.5 - 0.5 * (TAU * t).cos()) as f32
                } else {
                    (0.5 - 0.5 * (TAU * t).cos()).sqrt() as f32
                }
            })
            .collect();
        let mut s = Self {
            fs,
            n,
            hop,
            follower: realtime.then(|| Follower::new(n / 4)),
            fast: realtime.then(|| Fast::new(n / 8, fs)),
            fast_attack: pole(0.4, fs),
            scale: 1.0 / window.iter().map(|&w| w as f64).sum::<f64>().powi(2),
            fft: Fft::new(n),
            window,
            ring: vec![[0.0; 2]; n],
            at: 0,
            filled: 0,
            work: vec![[0.0; 2]; n],
            tail: vec![[0.0; 2]; n],
            ready: vec![[0.0; 2]; hop],
            settings: Settings::default(),
            ess_range: vec![0.0; half],
            harsh_range: vec![0.0; half],
            ranges: [0.0; 5],
            near: vec![[0; 2]; half],
            wide: vec![[0; 2]; half],
            tilt: (0..half).map(|k| (k as f64).powf(1.5)).collect(),
            power: vec![0.0; half],
            sums: vec![0.0; half + 1],
            cut: vec![0.0; half],
            deepest: 0.0,
            glide: pole(8.0, fs),
            mix: Smooth::at(1.0),
            output: Smooth::at(1.0),
            delta: Smooth::at(0.0),
            bypass: Smooth::at(0.0),
            delay: Delay::new(if realtime { 0 } else { n }),
        };
        for (k, near) in s.near.iter_mut().enumerate() {
            let w = (k as f64 * 0.03).max(1.0);
            *near = [(k as f64 - w).max(1.0) as u32, ((k as f64 + w) as usize + 1).min(half) as u32];
        }
        s.set_params(host);
        s.reset();
        s
    }
    /// What a sound gains that is left alone.
    pub fn gain(&self) -> f32 {
        1.0 + (self.output.now - 1.0) * self.mix.now
    }
    pub fn latency(&self) -> usize {
        if self.follower.is_some() { 0 } else { self.n }
    }
    pub fn reset(&mut self) {
        for b in [&mut self.ring, &mut self.tail, &mut self.ready] {
            b.fill([0.0; 2]);
        }
        self.cut.fill(0.0);
        self.power.fill(0.0);
        (self.at, self.filled, self.deepest) = (0, 0, 0.0);
        self.delay.clear();
        if let Some(f) = &mut self.follower {
            f.reset();
        }
        if let Some(f) = &mut self.fast {
            f.reset();
        }
        for s in [&mut self.mix, &mut self.output, &mut self.delta, &mut self.bypass] {
            s.now = s.target;
        }
    }
    pub fn set_params(&mut self, host: &Values) {
        let v = |i: usize| DEFS[i].to_plain(host[i]);
        let hop_ms = self.hop as f64 / self.fs * 1000.0;
        let per_hop = |ms: f64| (1.0 - (-hop_ms / ms).exp()) as f32;
        let sharp = v(HARSH_SHARP) * 0.01;
        let release_ms = 300.0 * 0.05f64.powf(v(SPEED) * 0.01);
        let full = self.settings.ess * self.settings.max_cut;
        self.settings = Settings {
            ess: (v(ESS) * 0.01) as f32,
            // How far the sibilant range must stand above the body of the voice, in dB
            sense: (10.0 - v(ESS_SENSE) * 0.24) as f32,
            harsh: (v(HARSH) * 0.025) as f32,
            margin: (2.5 + 2.0 * sharp) as f32,
            max_cut: v(MAX_CUT) as f32,
            attack: per_hop(4.0),
            release: per_hop(release_ms),
            settle: 1.0 - 0.6f32.powf(self.hop as f32 * OVERLAP as f32 / self.n as f32),
        };
        if let Some(f) = &mut self.fast {
            // Lets go sooner than the spectral mode, whose bins recover one by one: this cut covers the
            // whole range and would dull the vowel after an "s".
            f.release = pole(release_ms * 0.35, self.fs);
            f.stale |= full != self.settings.ess * self.settings.max_cut;
        }
        let ranges = [v(ESS_LOW), v(ESS_HIGH), v(HARSH_LOW), v(HARSH_HIGH), sharp];
        if ranges != self.ranges {
            self.ranges = ranges;
            if let Some(f) = &mut self.fast {
                f.tune(ranges[0].min(ranges[1]), ranges[0].max(ranges[1]), self.fs);
            }
            let bin = self.fs / self.n as f64;
            // Edges fade over a third of an octave.
            let inside = |f: f64, lo: f64, hi: f64| {
                let edge = |octaves: f64| (0.5 + octaves * 3.0).clamp(0.0, 1.0);
                (edge((f / lo).log2()) * edge((hi / f).log2())) as f32
            };
            let reach = 2f64.powf(0.9 - 0.6 * sharp);
            let half = self.n / 2;
            for k in 1..half {
                let f = k as f64 * bin;
                self.ess_range[k] = inside(f, ranges[0].min(ranges[1]), ranges[0].max(ranges[1]));
                self.harsh_range[k] = inside(f, ranges[2].min(ranges[3]), ranges[2].max(ranges[3]));
                let (lo, hi) = (k as f64 / reach, k as f64 * reach);
                self.wide[k] = [
                    (lo as u32).min(self.near[k][0].saturating_sub(2)).max(1),
                    (hi as usize + 1).max(self.near[k][1] as usize + 2).min(half) as u32,
                ];
            }
        }
        self.mix.target = (v(MIX) * 0.01) as f32;
        self.output.target = lin(v(OUTPUT) as f32);
        self.delta.target = v(DELTA) as f32;
        self.bypass.target = v(BYPASS) as f32;
    }

    /// Current reduction (dB, 0 or less) at the display's points.
    pub fn curve(&self, point: usize) -> f32 {
        let f = 20.0 * 1000f64.powf(point as f64 / (POINTS - 1) as f64);
        let k = f / self.fs * self.n as f64;
        let i = (k as usize).min(self.cut.len() - 2);
        let t = (k - i as f64).min(1.0) as f32;
        let ess = self.fast.as_ref().map_or(0.0, |f| f.now);
        let cut = |i: usize| self.cut[i] + ess * self.ess_range[i];
        -(cut(i) + (cut(i + 1) - cut(i)) * t) * (1.0 - self.bypass.now)
    }

    fn analyse(&mut self) {
        let half = self.n / 2;
        for k in 1..half {
            // Left and right share one transform; the two mirrored bins hold the sum of both.
            let (a, b) = (self.work[k], self.work[self.n - k]);
            let p = (a[0] * a[0] + a[1] * a[1] + b[0] * b[0] + b[1] * b[1]) as f64 * self.scale;
            let c = if p > self.power[k] { 0.8 } else { self.settings.settle as f64 };
            self.power[k] += (p - self.power[k]) * c;
        }
        let bin = self.fs / self.n as f64;
        let s = &self.settings;

        // De-ess: the sibilant range against the body of the voice, from 200 Hz up to it.
        let middle = (self.ranges[0] * self.ranges[1]).sqrt();
        let (mut high, mut weight, mut body) = (0f64, 0f64, 0f64);
        for k in 1..half {
            let w = self.ess_range[k] as f64;
            high += self.power[k] * w;
            weight += w;
            if (200.0..middle).contains(&(k as f64 * bin)) {
                body += self.power[k] * (1.0 - w);
            }
        }
        let mean = high / weight.max(1.0);
        let ratio = 10.0 * ((high + 1e-12) / (body + 1e-12)).log10() as f32;
        let quick = self.fast.as_ref().map(|f| f.now);
        let ess = if high > 1e-6 && quick.is_none() {
            let t = ((ratio - s.sense) / 9.0).clamp(0.0, 1.0);
            s.ess * s.max_cut * t * t * (3.0 - 2.0 * t)
        } else {
            0.0
        };

        // Harshness is judged on a tilted spectrum, on which ordinary music is about level.
        self.sums[1] = 0.0;
        for k in 1..half {
            self.sums[k + 1] = self.sums[k] + self.power[k] * self.tilt[k];
        }
        self.deepest = 0.0;
        for k in 1..half {
            let total = |r: [u32; 2]| (self.sums[r[1] as usize] - self.sums[r[0] as usize], (r[1] - r[0]) as f64);
            let (near, near_n) = total(self.near[k]);
            let mut goal = 0f32;
            let local = near / near_n / self.tilt[k];
            if self.harsh_range[k] > 0.0 && s.harsh > 0.0 && local > 1e-8 {
                let (wide, wide_n) = total(self.wide[k]);
                let around = ((wide - near) / (wide_n - near_n).max(1.0)).max(1e-30);
                let excess = 10.0 * (near / near_n / around).log10() as f32 - s.margin;
                goal += (excess * s.harsh).max(0.0) * self.harsh_range[k];
            }
            if ess > 0.0 && self.ess_range[k] > 0.0 {
                // Lean on the strongest part of the hiss rather than on the whole range alike.
                let stands_out = 10.0 * ((local + 1e-12) / (mean + 1e-12)).log10() as f32;
                goal += ess * self.ess_range[k] * (0.8 + stands_out / 20.0).clamp(0.2, 1.0);
            }
            // Whatever the quick de-esser already takes counts towards the limit.
            let goal = goal.min((s.max_cut - quick.unwrap_or(0.0) * self.ess_range[k]).max(0.0));
            let c = if goal > self.cut[k] { s.attack } else { s.release };
            self.cut[k] += (goal - self.cut[k]) * c;
            if self.cut[k] < 1e-3 {
                self.cut[k] = 0.0;
            }
            self.deepest = self.deepest.max(self.cut[k]);
        }
    }

    fn process_frame(&mut self) {
        let (n, half) = (self.n, self.n / 2);
        for (i, w) in self.work.iter_mut().enumerate() {
            let x = self.ring[(self.at + i) % n];
            *w = [x[0] * self.window[i], x[1] * self.window[i]];
        }
        self.fft.forward(&mut self.work);
        self.analyse();
        // Neighbouring bins blend a little, which keeps the change short in time.
        let blend = |cut: &[f32], k: usize| (cut[k.max(2) - 1] + 2.0 * cut[k] + cut[(k + 1).min(half - 1)]) * 0.25;
        if let Some(f) = &mut self.follower {
            let active = self.deepest > 0.0;
            if active {
                self.work.fill([0.0; 2]);
                for k in 1..half {
                    let g = -blend(&self.cut, k) * (std::f32::consts::LN_10 / 20.0);
                    (self.work[k][0], self.work[n - k][0]) = (g, g);
                }
            }
            f.design(&self.fft, &mut self.work, active);
            if let Some(f) = &mut self.fast {
                if std::mem::take(&mut f.stale) {
                    let full = self.settings.ess * self.settings.max_cut;
                    self.work.fill([0.0; 2]);
                    for k in 1..half {
                        let g = -blend(&self.ess_range, k) * full * (std::f32::consts::LN_10 / 20.0);
                        (self.work[k][0], self.work[n - k][0]) = (g, g);
                    }
                    f.cut.design(&self.fft, &mut self.work, full > 0.0);
                } else {
                    f.cut.settle();
                }
            }
            return;
        }
        if self.deepest > 0.0 {
            // Keep only what is to be removed, as a negative signal to add.
            for i in [0, half] {
                self.work[i] = [0.0; 2];
            }
            for k in 1..half {
                let g = lin(-blend(&self.cut, k)) - 1.0;
                for i in [k, n - k] {
                    self.work[i] = self.work[i].map(|v| v * g);
                }
            }
            self.fft.inverse(&mut self.work);
            let scale = 2.0 / (OVERLAP * n) as f32;
            for ((t, w), win) in self.tail.iter_mut().zip(&self.work).zip(&self.window) {
                t[0] += w[0] * win * scale;
                t[1] += w[1] * win * scale;
            }
        }
        let hop = self.hop;
        self.ready.copy_from_slice(&self.tail[..hop]);
        self.tail.copy_within(hop.., 0);
        self.tail[n - hop..].fill([0.0; 2]);
    }

    pub fn tick(&mut self, x: [f32; 2]) -> ([f32; 2], Telemetry) {
        for s in [&mut self.mix, &mut self.output, &mut self.delta, &mut self.bypass] {
            s.next(self.glide);
        }
        let change = match &mut self.follower {
            Some(f) => {
                let t = (self.filled + 1) as f32 / self.hop as f32;
                let mut change = f.tick(x, t, true);
                if let Some(e) = &mut self.fast {
                    let full = self.settings.ess * self.settings.max_cut;
                    e.listen(x, self.settings.sense, full, self.fast_attack);
                    let less = std::array::from_fn(|c| x[c] + change[c]);
                    // Fading the full cut in to where the range as a whole is down by `now`
                    let part = if e.now > 0.0 { ((1.0 - lin(-e.now)) / (1.0 - lin(-full)).max(1e-6)).min(1.0) } else { 0.0 };
                    let ess = e.cut.tick(less, t, part > 0.0);
                    change = std::array::from_fn(|c| change[c] + ess[c] * part);
                }
                change
            }
            None => self.ready[self.filled],
        };
        let dry = self.delay.run(x, self.latency());
        self.ring[self.at] = x;
        self.at = (self.at + 1) % self.n;
        self.filled += 1;
        if self.filled == self.hop {
            self.filled = 0;
            self.process_frame();
        }
        let mut t = Telemetry { input: dry[0].abs().max(dry[1].abs()), ..Default::default() };
        let b = self.bypass.now;
        let out = if b == 1.0 {
            dry
        } else {
            t.gain_db = -self.deepest.max(self.fast.as_ref().map_or(0.0, |f| f.now));
            std::array::from_fn(|c| {
                let y = dry[c] + change[c] * self.mix.now;
                let y = y + (-change[c] - y) * self.delta.now;
                let y = y * self.output.now;
                y + (dry[c] - y) * b
            })
        };
        t.output = out[0].abs().max(out[1].abs());
        (out, t)
    }
}
