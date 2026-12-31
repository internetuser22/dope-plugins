//! Tape: record emphasis -> magnetic saturation -> playback, then head bump, hiss and wow.
//!
//! *Classic* bends the wave itself. *Smooth* gets most of the same squash from the level, lows and
//! highs apart, and bends only what is left, so it adds far fewer overtones.
//!
//! With enough bias, tape follows the Langevin function `coth(x) - 1 / x`. The highs are boosted
//! going in and cut coming out, as on a real machine, so they saturate first. Tape speed sets where
//! all of this happens: slower means more bump lower down, softer highs and earlier saturation.

use crate::dsp::{db, lin, pole, Delay, Resampler, Smooth, Svf, SvfCoef, Telemetry};
use crate::params::{choice, d, Curve, Def, Unit, Values, ONOFF};
use std::f64::consts::TAU;

pub const SPEED: usize = 0;
pub const DRIVE: usize = 1;
pub const BIAS: usize = 2;
pub const BUMP: usize = 3;
pub const WEAR: usize = 4;
pub const WOW: usize = 5;
pub const HISS: usize = 6;
pub const MIX: usize = 7;
pub const OUTPUT: usize = 8;
pub const MATCH: usize = 9;
pub const BYPASS: usize = 10;

/// Comes after Delta, see `Module::extras`.
pub const MODE: usize = 12;
pub const MODES: &[&str] = &["Smooth", "Classic"];

pub const SPEEDS: &[&str] = &["7.5 ips", "15 ips", "30 ips"];

pub static DEFS: [Def; 11] = [
    choice("Speed", "Tape", SPEEDS, 1.0),
    d("Drive", "Tape", -12.0, 24.0, 0.0, Curve::Linear, Unit::SignedDb),
    d("Bias", "Tape", -100.0, 100.0, 0.0, Curve::Linear, Unit::Percent),
    d("Head Bump", "Tape", 0.0, 100.0, 50.0, Curve::Linear, Unit::Percent),
    d("Wear", "Tape", 0.0, 100.0, 0.0, Curve::Linear, Unit::Percent),
    d("Wow", "Tape", 0.0, 100.0, 0.0, Curve::Linear, Unit::Percent),
    d("Hiss", "Tape", 0.0, 100.0, 0.0, Curve::Linear, Unit::Percent),
    d("Mix", "Output", 0.0, 100.0, 100.0, Curve::Linear, Unit::Percent),
    d("Output", "Output", -24.0, 24.0, 0.0, Curve::Linear, Unit::SignedDb),
    choice("Match Level", "Output", ONOFF, 1.0),
    choice("Bypass", "Output", ONOFF, 0.0),
];

/// Full scale in units of the magnetisation curve.
const LEVEL: f32 = 2.0;

/// The curve for magnetisation: slope 1 at rest, levelling off at 3.
fn magnetise(x: f32, bias: f32) -> f32 {
    let x = x * (1.0 + 0.3 * bias.max(0.0));
    let y = if x.abs() < 0.3 {
        let q = x * x;
        x * (1.0 - q / 15.0 + q * q * (2.0 / 315.0))
    } else {
        3.0 * (1.0 / x.tanh() - 1.0 / x)
    };
    let y = y / (1.0 + 0.3 * bias.max(0.0));
    // Too little bias: quiet passages hardly move the magnets, which roughens every zero crossing.
    let lazy = 0.4 * (-bias).max(0.0);
    y - lazy * x / (1.0 + (x / 0.08) * (x / 0.08))
}
/// Smooth mode: how much of the squash is done by turning down, in dB, and how gently the rest bends.
const EASED: f32 = 0.7;
const GENTLE: f32 = 0.45;

fn ease(level: f32) -> f32 {
    if level < 1e-3 { 1.0 } else { (magnetise(level, 0.0) / level).powf(EASED) }
}
fn bend_gently(x: f32, bias: f32) -> f32 {
    magnetise(x * GENTLE, bias) / GENTLE
}
/// Either mode's curve for a steady tone: `x` is a point of the wave, `top` its peak, which the
/// follower comes this close to.
fn steady(x: f32, top: f32, bias: f32, smooth: bool) -> f32 {
    if smooth { bend_gently(x * ease(top * 0.96), bias) } else { magnetise(x, bias) }
}
/// What saturation takes from a sine of this peak level, in dB.
pub fn squash_db(level: f32, bias: f32, smooth: bool) -> f32 {
    let x = lin(level) * LEVEL;
    db(steady(x, x, bias, smooth)) - db(x)
}

/// Follows the level of the lows and the highs, and eases each down.
#[derive(Clone, Copy, Default)]
struct Easer {
    low: f32,
    envelopes: [f32; 2],
    goals: [f32; 2],
    gains: [f32; 2],
}
/// Coefficients for it: split, then rise and fall of the lows and the highs, then the gains' glide.
#[derive(Clone, Copy, Default)]
struct Ease {
    split: f32,
    rise: [f32; 2],
    fall: [f32; 2],
    glide: f32,
}
impl Easer {
    /// `decide` on new gains; once per sample of the project is enough.
    fn run(&mut self, k: &Ease, x: f32, decide: bool) -> f32 {
        self.low += (x - self.low) * k.split;
        let parts = [self.low, x - self.low];
        let mut y = 0.0;
        for i in 0..2 {
            let (a, env) = (parts[i].abs(), &mut self.envelopes[i]);
            *env += (a - *env) * if a > *env { k.rise[i] } else { k.fall[i] };
            if decide {
                self.goals[i] = ease(*env);
            }
            self.gains[i] += (self.goals[i] - self.gains[i]) * k.glide;
            y += parts[i] * self.gains[i];
        }
        y
    }
}

/// The linear part of the machine. Everything glides, tape speed included.
#[derive(Clone, Copy, PartialEq)]
pub struct Machine {
    /// Doublings from 7.5 ips
    speed: f64,
    bump: f64,
    wear: f64,
    bias: f64,
}

impl Machine {
    pub fn from_values(v: &dyn Fn(usize) -> f64) -> Self {
        Self { speed: v(SPEED), bump: v(BUMP) * 0.01, wear: v(WEAR) * 0.01, bias: v(BIAS) * 0.01 }
    }
    fn toward(&mut self, to: &Self, c: f64) {
        for (a, b) in [
            (&mut self.speed, to.speed), (&mut self.bump, to.bump), (&mut self.wear, to.wear), (&mut self.bias, to.bias),
        ] {
            *a = if (b - *a).abs() < 1e-4 { b } else { *a + (b - *a) * c };
        }
    }
    /// Record emphasis: where it begins, and how much there is at the top.
    fn emphasis(&self) -> (f64, f64) {
        (1600.0 * self.speed.exp2(), 4.0 - self.speed)
    }
    fn bump_hz(&self) -> f64 {
        35.0 * (0.75 * self.speed).exp2()
    }
    fn bump_gain(&self) -> f64 {
        10f64.powf(self.bump * 5.0 / 20.0)
    }
    fn floor_hz(&self) -> f64 {
        self.bump_hz() * 0.35
    }
    fn loss_hz(&self) -> f64 {
        13000.0 * (0.6 * self.speed).exp2() * 0.25f64.powf(self.wear) * (1.0 - 0.35 * self.bias.max(0.0))
    }
    /// Frequency response in dB, for quiet signals.
    pub fn response_db(&self, f: f64) -> f64 {
        let second = |r: f64, q: f64| (1.0 - r * r).powi(2) + (r / q).powi(2);
        let (low, high) = (f / self.floor_hz(), f / self.loss_hz());
        let r = f / self.bump_hz();
        let (a, d) = (r / BUMP_Q, 1.0 - r * r);
        let more = (self.bump_gain() - 1.0) / (d * d + a * a);
        let bump = (1.0 + more * a * a).powi(2) + (more * a * d).powi(2);
        10.0 * (low.powi(4) / second(low, FLOOR_Q) / second(high, LOSS_Q) * bump).log10()
    }
}
const BUMP_Q: f64 = 1.0;
const FLOOR_Q: f64 = 0.8;
const LOSS_Q: f64 = 0.65;

/// First-order shelf and its exact opposite.
#[derive(Clone, Copy, Default)]
struct Shelf {
    b: [f64; 2],
    a: [f64; 2],
}
impl Shelf {
    fn new(hz: f64, top: f64, fs: f64) -> Self {
        let part = |f: f64| {
            let t = 2.0 * fs / (TAU * f);
            [1.0 + t, 1.0 - t]
        };
        Self { b: part(hz), a: part(hz * top) }
    }
    fn boost(&self, s: &mut [f64; 2], x: f64) -> f64 {
        let y = (self.b[0] * x + self.b[1] * s[0] - self.a[1] * s[1]) / self.a[0];
        *s = [x, y];
        y
    }
    fn undo(&self, s: &mut [f64; 2], x: f64) -> f64 {
        Self { b: self.a, a: self.b }.boost(s, x)
    }
}

#[derive(Clone, Copy, Default)]
struct Channel {
    record: [f64; 2],
    play: [f64; 2],
    loss: Svf,
    floor: Svf,
    bump: Svf,
    dull: f32,
    easer: Easer,
}

fn oversampling(fs: f64) -> usize {
    if fs < 60000.0 { 4 } else if fs < 120000.0 { 2 } else { 1 }
}
/// Room for the wow to move in, both ways.
fn slack(fs: f64) -> usize {
    (0.0012 * fs).ceil() as usize
}
pub fn latency(fs: f64) -> usize {
    Resampler::latency(oversampling(fs)) + slack(fs)
}

pub struct Tape {
    fs: f64,
    os: usize,
    now: Machine,
    goal: Machine,
    shelf: Shelf,
    loss: SvfCoef,
    floor: SvfCoef,
    bump: SvfCoef,
    count: u32,
    glide: f32,
    drive: Smooth,
    output: Smooth,
    mix: Smooth,
    wow: Smooth,
    hiss: f32,
    hiss_goal: f32,
    bypass: Smooth,
    /// 1 for Smooth, 0 for Classic
    smooth: Smooth,
    ease: Ease,
    ch: [Channel; 2],
    resampler: Resampler,
    reel: Vec<[f32; 2]>,
    at: usize,
    phase: [f64; 4],
    seed: u32,
    dry: Delay,
    /// Loudest going in and coming out of the magnetisation
    peaks: [f32; 2],
    fall: f32,
}

impl Tape {
    pub fn new(fs: f64, host: &Values) -> Self {
        let os = oversampling(fs);
        let machine = Machine::from_values(&|i| DEFS[i].to_plain(host[i]));
        let mut t = Self {
            fs,
            os,
            now: machine,
            goal: machine,
            shelf: Shelf::default(),
            loss: Default::default(),
            floor: Default::default(),
            bump: Default::default(),
            count: 0,
            glide: pole(8.0, fs),
            drive: Smooth::at(1.0),
            output: Smooth::at(1.0),
            mix: Smooth::at(1.0),
            wow: Smooth::at(0.0),
            hiss: 0.0,
            hiss_goal: 0.0,
            bypass: Smooth::at(0.0),
            smooth: Smooth::at(1.0),
            ease: {
                let c = |ms: f64| pole(ms, fs * os as f64);
                Ease { split: c(0.06), rise: [c(2.0), c(0.3)], fall: [c(120.0), c(40.0)], glide: c(0.5) }
            },
            ch: Default::default(),
            resampler: Resampler::new(os),
            reel: vec![[0.0; 2]; 2 * slack(fs) + 8],
            at: 0,
            phase: [0.0; 4],
            seed: 0x9e37_79b9,
            dry: Delay::new(latency(fs)),
            peaks: [0.0; 2],
            fall: pole(30.0, fs),
        };
        t.set_params(host);
        t.reset();
        t
    }
    /// What a quiet sound gains on the way through.
    pub fn gain(&self) -> f32 {
        1.0 + (self.drive.now * self.output.now - 1.0) * self.mix.now
    }
    pub fn latency(&self) -> usize {
        latency(self.fs)
    }
    pub fn reset(&mut self) {
        self.ch = Default::default();
        self.ch.iter_mut().for_each(|c| (c.easer.goals, c.easer.gains) = ([1.0; 2], [1.0; 2]));
        self.smooth.now = self.smooth.target;
        self.resampler = Resampler::new(self.os);
        self.reel.fill([0.0; 2]);
        self.dry.clear();
        (self.peaks, self.phase, self.count) = ([0.0; 2], [0.0; 4], 0);
        self.now = self.goal;
        self.hiss = self.hiss_goal;
        for s in [&mut self.drive, &mut self.output, &mut self.mix, &mut self.wow, &mut self.bypass] {
            s.now = s.target;
        }
        self.tune();
    }
    fn tune(&mut self) {
        let (m, inner) = (&self.now, self.fs * self.os as f64);
        let (hz, top) = m.emphasis();
        self.shelf = Shelf::new(hz, top, inner);
        self.loss = SvfCoef::new(m.loss_hz(), LOSS_Q, inner);
        self.floor = SvfCoef::new(m.floor_hz(), FLOOR_Q, self.fs);
        self.bump = SvfCoef::new(m.bump_hz(), BUMP_Q, self.fs);
    }
    pub fn set_params(&mut self, host: &Values) {
        let v = |i: usize| DEFS[i].to_plain(host[i]);
        self.goal = Machine::from_values(&v);
        let smooth = host[MODE] < 0.5;
        self.smooth.target = smooth as u8 as f32;
        let drive = v(DRIVE) as f32;
        // Judged by a tone at -12 dB: its own level afterwards, without the harmonics
        let top = lin(drive - 12.0) * LEVEL;
        let tone: f32 = (0..32).map(|i| (i as f32 + 0.5) / 32.0 * std::f32::consts::PI).map(|a| steady(top * a.sin(), top, 0.0, smooth) * a.sin()).sum();
        let level = if v(MATCH) > 0.5 { db(top) - db(tone / 16.0) - drive } else { 0.0 };
        self.drive.target = lin(drive);
        self.output.target = lin(v(OUTPUT) as f32 + level);
        self.mix.target = (v(MIX) * 0.01) as f32;
        self.wow.target = (v(WOW) * 0.01) as f32;
        let hiss = v(HISS) as f32;
        self.hiss_goal = if hiss > 0.0 { lin(-90.0 + 0.45 * hiss) } else { 0.0 };
        self.bypass.target = v(BYPASS) as f32;
    }
    fn noise(&mut self) -> f32 {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        (self.seed as f64 / u32::MAX as f64 * 2.0 - 1.0) as f32 * 1.732
    }
    /// Where the tape has drifted to, in samples.
    fn drift(&mut self) -> f64 {
        const PARTS: [(f64, f64); 4] = [(0.55, 0.45), (1.27, 0.16), (6.3, 0.02), (9.7, 0.012)]; // Hz, ms
        let mut sum = 0.0;
        for (phase, (hz, ms)) in self.phase.iter_mut().zip(PARTS) {
            *phase = (*phase + hz / self.fs).fract();
            sum += (*phase * TAU).sin() * ms;
        }
        sum * (1.4 - 0.35 * self.now.speed) * 0.001 * self.fs * self.wow.now as f64
    }

    pub fn tick(&mut self, x: [f32; 2]) -> ([f32; 2], Telemetry) {
        for s in [&mut self.drive, &mut self.output, &mut self.mix, &mut self.wow, &mut self.bypass] {
            s.next(self.glide);
        }
        let smooth = self.smooth.next(self.glide);
        self.hiss += (self.hiss_goal - self.hiss) * self.glide;
        if self.now != self.goal && self.count % 16 == 0 {
            let goal = self.goal;
            self.now.toward(&goal, (16.0 * self.glide as f64 * 0.4).min(1.0));
            self.tune();
        }
        self.count = self.count.wrapping_add(1);

        let into = self.drive.now * LEVEL;
        let bias = self.now.bias as f32;
        let mut up = self.resampler.up(x.map(|s| s * into));
        let mut loud = [0f32; 2];
        for (c, ch) in self.ch.iter_mut().enumerate() {
            for (i, sub) in up[..self.os].iter_mut().enumerate() {
                let hot = self.shelf.boost(&mut ch.record, sub[c] as f64) as f32;
                // Always listening, so that switching over is seamless
                let eased = ch.easer.run(&self.ease, hot, i == 0);
                let mut held = if smooth < 1.0 { magnetise(hot, bias) } else { 0.0 };
                if smooth > 0.0 {
                    held += (bend_gently(eased, bias) - held) * smooth;
                }
                loud = [loud[0].max(hot.abs()), loud[1].max(held.abs())];
                let y = self.shelf.undo(&mut ch.play, held as f64);
                sub[c] = ch.loss.run(&self.loss, y).0 as f32;
            }
        }
        for (p, l) in self.peaks.iter_mut().zip(loud) {
            *p = if l > *p { l } else { *p + (l - *p) * self.fall };
        }
        let mut y = self.resampler.down(up);
        let more = self.now.bump_gain() - 1.0;
        for (c, ch) in self.ch.iter_mut().enumerate() {
            let s = ch.floor.run(&self.floor, y[c] as f64 / LEVEL as f64).1;
            let (low, high) = ch.bump.run(&self.bump, s);
            y[c] = (s + more * (s - low - high)) as f32;
        }
        if self.hiss > 1e-7 {
            for c in 0..2 {
                let n = self.noise();
                let dull = &mut self.ch[c].dull;
                *dull += (n - *dull) * 0.6;
                y[c] += *dull * self.hiss;
            }
        }

        // The reel: written here, read a moment ago, at an uneven pace.
        let n = self.reel.len();
        self.reel[self.at] = y;
        let back = slack(self.fs) as f64 + if self.wow.now > 0.0 { self.drift() } else { 0.0 };
        let (whole, part) = (back.floor() as usize, back.fract() as f32);
        let tape = |k: usize| self.reel[(self.at + n - k) % n];
        let mut wet = tape(whole);
        if part > 0.0 {
            let (a, b, d, e) = (tape(whole - 1), wet, tape(whole + 1), tape(whole + 2));
            wet = std::array::from_fn(|c| {
                let (a, b, d, e) = (a[c], b[c], d[c], e[c]);
                let (p, q, r) = ((d - a) * 0.5, a - 2.5 * b + 2.0 * d - 0.5 * e, 0.5 * (e - a) + 1.5 * (b - d));
                ((r * part + q) * part + p) * part + b
            });
        }
        self.at = (self.at + 1) % n;

        let dry = self.dry.run(x, latency(self.fs));
        let mut t = Telemetry { input: dry[0].abs().max(dry[1].abs()), ..Default::default() };
        let (m, b) = (self.mix.now, self.bypass.now);
        if b == 1.0 {
            t.output = t.input;
            t.key = t.input;
            return (dry, t);
        }
        t.key = self.peaks[0] / LEVEL;
        if self.peaks[0] > 1e-4 {
            t.gain_db = (db(self.peaks[1]) - db(self.peaks[0])).min(0.0);
        }
        let out: [f32; 2] = std::array::from_fn(|c| {
            let y = dry[c] + (wet[c] * self.output.now - dry[c]) * m;
            y + (dry[c] - y) * b
        });
        t.output = out[0].abs().max(out[1].abs());
        (out, t)
    }
}
