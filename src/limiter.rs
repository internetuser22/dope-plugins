//! Limiter with two characters and a ceiling behind them.
//!
//! *Clean* looks ahead: the gain glides down before a peak arrives, stays down for as long as a bass
//! note takes to swing back, and only then recovers. Nothing bends the wave.
//!
//! *Diode* is a diode bridge. It shunts part of the signal through diodes, more of it the more control current they
//! carry. In units of the diode voltage, input `x` and output `u` obey `x = u + k * tanh(u)`:
//! quiet signals lose `1 / (1 + k)`, but the diodes run out of current on peaks, which therefore
//! come through louder and bent. So it colours only while it works, and it lets peaks past. The
//! ceiling is an ordinary lookahead limiter on true peaks that catches those.

use crate::dsp::{bessel, db, lin, pole, Delay, History, Resampler, Smooth, Svf, SvfCoef, Telemetry, BUTTER4_Q};
use crate::params::{choice, d, structural, Curve, Def, Unit, Values, ONOFF};
use std::collections::VecDeque;
use std::f64::consts::PI;

pub const DRIVE: usize = 0;
pub const THRESHOLD: usize = 1;
pub const ATTACK: usize = 2;
pub const RECOVERY: usize = 3;
pub const AUTO_RECOVERY: usize = 4;
pub const COLOUR: usize = 5;
pub const KEY_SOURCE: usize = 6;
pub const KEY_HP: usize = 7;
pub const KEY_LP: usize = 8;
pub const KEY_LISTEN: usize = 9;
pub const LINK: usize = 10;
pub const MIX: usize = 11;
pub const MAKEUP: usize = 12;
pub const AUTO_GAIN: usize = 13;
pub const CEILING: usize = 14;
pub const CEILING_ON: usize = 15;
pub const BYPASS: usize = 16;

/// Comes after Delta, see `Module::extras`.
pub const MODE: usize = 18;
pub const MODES: &[&str] = &["Clean", "Diode"];

pub static DEFS: [Def; 17] = [
    d("Drive", "Bridge", -24.0, 24.0, 0.0, Curve::Linear, Unit::SignedDb),
    d("Threshold", "Bridge", -40.0, 0.0, -12.0, Curve::Linear, Unit::Db),
    d("Attack", "Bridge", 0.2, 30.0, 2.0, Curve::Log, Unit::Ms),
    d("Recovery", "Bridge", 25.0, 1500.0, 150.0, Curve::Log, Unit::Ms),
    choice("Auto Recovery", "Bridge", ONOFF, 0.0),
    d("Colour", "Bridge", 0.0, 100.0, 50.0, Curve::Linear, Unit::Percent),
    choice("Key Source", "Sidechain", &["Internal", "External"], 0.0),
    d("Key High-pass", "Sidechain", 20.0, 20000.0, 20.0, Curve::Log, Unit::HpHz),
    d("Key Low-pass", "Sidechain", 20.0, 20000.0, 20000.0, Curve::Log, Unit::LpHz),
    choice("Key Listen", "Sidechain", ONOFF, 0.0),
    d("Stereo Link", "Sidechain", 0.0, 100.0, 100.0, Curve::Linear, Unit::Percent),
    d("Mix", "Output", 0.0, 100.0, 100.0, Curve::Linear, Unit::Percent),
    d("Makeup", "Output", -24.0, 24.0, 0.0, Curve::Linear, Unit::SignedDb),
    choice("Auto Gain", "Output", ONOFF, 0.0),
    d("Ceiling", "Output", -24.0, 0.0, -1.0, Curve::Linear, Unit::Db),
    structural(choice("Ceiling Enable", "Output", ONOFF, 1.0)),
    choice("Bypass", "Output", ONOFF, 0.0),
];

const KNEE: f32 = 8.0;
const SLOPE: f32 = 0.95; // 20:1
const MOST: f32 = 40.0;

/// What the bridge takes from a steady level, in dB: zero or negative.
pub fn gain_db(level: f32, threshold: f32) -> f32 {
    let (x, half) = (level - threshold, KNEE * 0.5);
    let past = if x <= -half {
        return 0.0;
    } else if x < half {
        (x + half) * (x + half) / (2.0 * KNEE)
    } else {
        x
    };
    -(past * SLOPE).min(MOST)
}

/// Solve `x = u + k * (tanh(u + lean) - tanh(lean))` for u.
fn bridge(x: f32, k: f32, lean: f32, tanh_lean: f32) -> f32 {
    // Both guesses lie short of the answer, from where Newton's method homes in without overshoot.
    let mut u = x / (1.0 + k);
    if x.abs() - k > u.abs() {
        u = x - k.copysign(x);
    }
    for _ in 0..8 {
        let t = (u + lean).tanh();
        let miss = u + k * (t - tanh_lean) - x;
        u -= miss / (1.0 + k * (1.0 - t * t));
        if miss.abs() < 1e-6 * (1.0 + x.abs()) {
            break;
        }
    }
    u
}

pub(crate) fn oversampling(fs: f64) -> usize {
    if fs < 60000.0 { 4 } else if fs < 120000.0 { 2 } else { 1 }
}
/// Samples over which the ceiling's gain moves.
fn ramp(fs: f64) -> usize {
    (0.0015 * fs).round() as usize
}
/// How far Clean looks ahead: two averages of this length, one after the other.
fn glide(fs: f64) -> usize {
    (0.0015 * fs).round() as usize
}
pub fn latency(fs: f64, ceiling: bool, clean: bool) -> usize {
    let first = if clean { 2 * glide(fs) } else { Resampler::latency(oversampling(fs)) };
    first + if ceiling { Ceiling::latency(fs) } else { 0 }
}

/// Samples either side of a point that decide what the wave does between samples.
const REACH: usize = 48;
/// The gain stays down this long on both sides of a peak, which may lie between two samples.
const HOLD: usize = 1;
/// Gains are averaged as whole numbers, so that rounding never builds up and 1 stays exactly 1.
const ONE: f64 = (1u64 << 40) as f64;

/// A gain in dB, for Clean and for Dope Pop: the lowest wanted in a while, recovering slowly, averaged twice.
pub(crate) struct Glide {
    lowest: VecDeque<(u64, f32)>,
    now: u64,
    window: u64,
    held: f32,
    slow: f32,
    /// Averages of whole numbers, so that no reduction stays exactly none.
    rings: [Vec<i64>; 2],
    sums: [i64; 2],
}
/// Clean's hold. Longer than half a cycle of bass or the beating within a chord, so that the next peak
/// arrives before the gain lets go.
const HOLD_SECONDS: f64 = 0.025;
const DB: f32 = (1u32 << 24) as f32;

impl Glide {
    /// It arrives after two averages of `n` samples, and stays for `hold` more.
    pub(crate) fn new(n: usize, hold: usize) -> Self {
        let window = 2 * n + hold;
        Self {
            lowest: VecDeque::with_capacity(window + 2),
            now: 0,
            window: window as u64,
            held: 0.0,
            slow: 0.0,
            rings: [vec![0; n], vec![0; n]],
            sums: [0; 2],
        }
    }
    pub(crate) fn reset(&mut self) {
        self.lowest.clear();
        (self.now, self.held, self.slow, self.sums) = (0, 0.0, 0.0, [0; 2]);
        self.rings.iter_mut().for_each(|r| r.fill(0));
    }
    pub(crate) fn run(&mut self, want: f32, recovery: f32, slow: Option<[f32; 2]>) -> f32 {
        self.now += 1;
        while self.lowest.back().is_some_and(|l| l.1 >= want) {
            self.lowest.pop_back();
        }
        self.lowest.push_back((self.now, want));
        while self.lowest[0].0 + self.window < self.now {
            self.lowest.pop_front();
        }
        let low = self.lowest[0].1;
        if let Some(c) = slow {
            self.slow += (low - self.slow) * c[(low > self.slow) as usize];
        }
        let goal = if slow.is_some() { low.min(self.slow) } else { low };
        self.held = if goal < self.held { goal } else { self.held + (goal - self.held) * recovery };
        if self.held > -1e-4 {
            self.held = 0.0;
        }
        let mut v = (self.held * DB) as i64;
        for (ring, sum) in self.rings.iter_mut().zip(&mut self.sums) {
            let at = self.now as usize % ring.len();
            *sum += v - ring[at];
            ring[at] = v;
            v = *sum / ring.len() as i64;
        }
        v as f32 / DB
    }
}

/// The wave between two samples: windowed sincs for seven places on the way to the next one. Fewer
/// would miss peaks near the top of the spectrum: three let half a decibel past. Shorter ones read low
/// on hard-clipped sound, which is full of what lies up there.
struct Between([[f32; 2 * REACH]; 7]);

impl Between {
    fn new() -> Self {
        Self(std::array::from_fn(|i| {
            let part = (i + 1) as f64 / 8.0;
            let mut h: [f64; 2 * REACH] = std::array::from_fn(|i| {
                let t = REACH as f64 - i as f64 - part; // newest first
                let window = bessel(4.0 * (1.0 - (t / REACH as f64).powi(2)).max(0.0).sqrt()) / bessel(4.0);
                (PI * t).sin() / (PI * t) * window
            });
            let sum: f64 = h.iter().sum();
            h.iter_mut().for_each(|v| *v /= sum);
            h.map(|v| v as f32)
        }))
    }
    /// The highest point near the middle of these samples. Only looks between them if one is above
    /// `matters`, as otherwise nothing there could be of interest.
    fn peak(&self, recent: &[f32], matters: f32) -> f32 {
        let mut peak = recent[REACH].abs();
        if recent.iter().any(|s| s.abs() > matters) {
            for h in &self.0 {
                peak = peak.max(crate::smooth::dot(h, recent).abs());
            }
        }
        peak
    }
}

/// True-peak meter: the level now, falling by 20 dB a second, and the highest since the last reset.
pub struct TruePeak {
    between: Between,
    recent: [History; 2],
    pub now: [f32; 2],
    pub most: [f32; 2],
    fall: f32,
}

impl TruePeak {
    pub fn new(fs: f64) -> Self {
        Self {
            between: Between::new(),
            recent: std::array::from_fn(|_| History::new(2 * REACH)),
            now: [0.0; 2],
            most: [0.0; 2],
            fall: lin((-20.0 / fs) as f32),
        }
    }
    pub fn reset(&mut self) {
        self.recent.iter_mut().for_each(History::clear);
        (self.now, self.most) = ([0.0; 2], [0.0; 2]);
    }
    pub fn push(&mut self, x: [f32; 2]) {
        for c in 0..2 {
            self.recent[c].push(x[c]);
            let peak = self.between.peak(self.recent[c].recent(), self.now[c] * 0.3);
            self.now[c] = if peak > self.now[c] { peak } else if self.now[c] < 1e-6 { 0.0 } else { self.now[c] * self.fall };
            self.most[c] = self.most[c].max(peak);
        }
    }
}

pub(crate) struct Ceiling {
    /// Glides to its goal, and goes along with the sound it was held against.
    limit: f32,
    goal: f32,
    glide: f32,
    limits: Delay,
    ramp: usize,
    between: Between,
    recent: [History; 2],
    /// (time, gain wanted), rising: the front is the smallest in the window.
    lowest: VecDeque<(u64, f32)>,
    now: u64,
    held: f64,
    release: f64,
    ring: Vec<u64>,
    sum: u64,
    delay: Delay,
}

impl Ceiling {
    pub(crate) fn latency(fs: f64) -> usize {
        REACH + HOLD + ramp(fs)
    }
    /// A hair under, for what moving the gain does to the wave between samples
    pub(crate) fn set_limit(&mut self, ceiling: f32) {
        self.goal = lin(ceiling - 0.03);
    }
    pub(crate) fn new(fs: f64) -> Self {
        let ramp = ramp(fs);
        let mut c = Self {
            limit: 1.0,
            goal: 1.0,
            glide: pole(8.0, fs),
            limits: Delay::new(REACH + HOLD + ramp),
            ramp,
            between: Between::new(),
            recent: std::array::from_fn(|_| History::new(2 * REACH)),
            lowest: VecDeque::with_capacity(ramp + 2 * HOLD + 4),
            now: 0,
            held: 1.0,
            release: pole(60.0, fs) as f64,
            ring: vec![0; ramp],
            sum: 0,
            delay: Delay::new(REACH + HOLD + ramp),
        };
        c.reset();
        c
    }
    pub(crate) fn reset(&mut self) {
        self.recent.iter_mut().for_each(History::clear);
        self.lowest.clear();
        (self.now, self.held) = (0, 1.0);
        self.ring.fill(ONE as u64);
        self.sum = ONE as u64 * self.ramp as u64;
        self.delay.clear();
        self.limits.clear();
        self.limit = self.goal;
    }
    /// Returns the delayed, limited signal and the gain it was given.
    pub(crate) fn tick(&mut self, x: [f32; 2]) -> ([f32; 2], f32) {
        self.limit = if (self.goal - self.limit).abs() < 1e-6 { self.goal } else { self.limit + (self.goal - self.limit) * self.glide };
        let mut peak = 0f32;
        for (recent, x) in self.recent.iter_mut().zip(x) {
            recent.push(x);
            peak = peak.max(self.between.peak(recent.recent(), self.limit * 0.3));
        }
        let want = if peak > self.limit { self.limit / peak } else { 1.0 };
        self.now += 1;
        while self.lowest.back().is_some_and(|l| l.1 >= want) {
            self.lowest.pop_back();
        }
        self.lowest.push_back((self.now, want));
        while self.lowest[0].0 + ((self.ramp + 2 * HOLD) as u64) < self.now {
            self.lowest.pop_front();
        }
        let low = self.lowest[0].1 as f64;
        self.held = if low < self.held { low } else { self.held + (low - self.held) * self.release };
        if self.held > 1.0 - 1e-6 {
            self.held = 1.0;
        }
        let fixed = (self.held * ONE) as u64;
        let slot = self.now as usize % self.ramp;
        self.sum = self.sum - self.ring[slot] + fixed;
        self.ring[slot] = fixed;
        let gain = (self.sum as f64 / (ONE * self.ramp as f64)) as f32;
        let late = REACH + HOLD + self.ramp;
        let limit = self.limits.run([self.limit; 2], late)[0];
        (self.delay.run(x, late).map(|s| (s * gain).clamp(-limit, limit)), gain)
    }
}

#[derive(Clone, Copy, Default)]
struct Channel {
    env: f32,
    slow: f32,
    gr: f32,
    /// Depth of the bridge, `1 / gain - 1`.
    k: f32,
    dc: f32,
    /// The bridge's output with its gain undone: what the detector reads, as in the hardware.
    heard: f32,
}

pub struct Limiter {
    fs: f64,
    os: usize,
    threshold: f32,
    level: Smooth,
    lean: f32,
    attack_c: f32,
    recovery_c: f32,
    detect_c: f32,
    slow_c: [f32; 2],
    dc_c: f32,
    auto_recovery: bool,
    external: bool,
    link: f32,
    filters: [Option<[SvfCoef; 2]>; 2],
    freqs: (f64, f64),
    glide: f32,
    drive: Smooth,
    mix: Smooth,
    makeup: Smooth,
    listen: Smooth,
    bypass: Smooth,
    ch: [Channel; 2],
    svf: [[[Svf; 2]; 2]; 2],
    /// One per channel in Clean mode, which then does without the bridge
    clean: Option<[Glide; 2]>,
    resampler: Resampler,
    /// The input, driven and not, in step with what comes back from the bridge.
    driven: Delay,
    dry: Delay,
    ceiling: Option<Ceiling>,
    untouched: Delay,
    latency: usize,
    caught: f32,
}

impl Limiter {
    pub fn new(fs: f64, host: &Values) -> Self {
        let (os, on) = (oversampling(fs), host[CEILING_ON] > 0.5);
        let clean = host[MODE] < 0.5;
        let inner = latency(fs, false, clean);
        let latency = latency(fs, on, clean);
        let mut l = Self {
            fs,
            os,
            threshold: 0.0,
            level: Smooth::at(1.0),
            lean: 0.0,
            attack_c: 1.0,
            recovery_c: 1.0,
            detect_c: pole(8.0, fs),
            slow_c: [pole(200.0, fs), pole(1200.0, fs)],
            dc_c: pole(20.0, fs * os as f64),
            auto_recovery: false,
            external: false,
            link: 1.0,
            filters: [None, None],
            freqs: (0.0, 0.0),
            glide: pole(8.0, fs),
            drive: Smooth::at(1.0),
            mix: Smooth::at(1.0),
            makeup: Smooth::at(1.0),
            listen: Smooth::at(0.0),
            bypass: Smooth::at(0.0),
            ch: Default::default(),
            svf: Default::default(),
            clean: clean.then(|| [(); 2].map(|_| Glide::new(glide(fs), (HOLD_SECONDS * fs) as usize))),
            resampler: Resampler::new(os),
            driven: Delay::new(inner),
            dry: Delay::new(inner),
            ceiling: on.then(|| Ceiling::new(fs)),
            untouched: Delay::new(latency),
            latency,
            caught: 0.0,
        };
        l.set_params(host);
        l.reset();
        l
    }
    /// What a sound gains that is left alone.
    pub fn gain(&self) -> f32 {
        (1.0 + (self.drive.now - 1.0) * self.mix.now) * self.makeup.now
    }
    pub fn latency(&self) -> usize {
        self.latency
    }
    /// What the ceiling has lately taken off, in dB.
    pub fn caught(&self) -> f32 {
        self.caught
    }
    fn glides(&mut self) -> [&mut Smooth; 6] {
        [&mut self.drive, &mut self.mix, &mut self.makeup, &mut self.listen, &mut self.bypass, &mut self.level]
    }
    pub fn reset(&mut self) {
        self.ch = Default::default();
        self.svf = Default::default();
        self.clean.iter_mut().flatten().for_each(Glide::reset);
        self.resampler = Resampler::new(self.os);
        [&mut self.driven, &mut self.dry, &mut self.untouched].into_iter().for_each(Delay::clear);
        if let Some(c) = &mut self.ceiling {
            c.reset();
        }
        self.caught = 0.0;
        self.glides().into_iter().for_each(|s| s.now = s.target);
    }
    pub fn set_params(&mut self, host: &Values) {
        let v = |i: usize| DEFS[i].to_plain(host[i]);
        const T90: f64 = std::f64::consts::LN_10;
        self.threshold = v(THRESHOLD) as f32;
        let colour = (v(COLOUR) * 0.01) as f32;
        // How far into the diodes' bend a signal held at the threshold swings
        self.level.target = 1.4 * colour * colour.sqrt() / lin(self.threshold);
        self.lean = 0.15 * colour;
        self.attack_c = pole(v(ATTACK) / T90, self.fs);
        self.recovery_c = pole(v(RECOVERY) / T90, self.fs);
        self.auto_recovery = v(AUTO_RECOVERY) > 0.5;
        self.external = v(KEY_SOURCE) > 0.5;
        self.link = (v(LINK) * 0.01) as f32;
        let freqs = (v(KEY_HP), v(KEY_LP));
        if freqs != self.freqs {
            self.freqs = freqs;
            let make = |f: f64| BUTTER4_Q.map(|q| SvfCoef::new(f, q, self.fs));
            self.filters = [
                (freqs.0 > DEFS[KEY_HP].min * 1.001).then(|| make(freqs.0)),
                (freqs.1 < DEFS[KEY_LP].max * 0.999).then(|| make(freqs.1)),
            ];
        }
        let auto = if v(AUTO_GAIN) > 0.5 { -0.5 * gain_db(0.0, self.threshold) } else { 0.0 };
        self.drive.target = lin(v(DRIVE) as f32);
        self.makeup.target = lin(v(MAKEUP) as f32 + auto);
        self.mix.target = (v(MIX) * 0.01) as f32;
        self.listen.target = v(KEY_LISTEN) as f32;
        self.bypass.target = v(BYPASS) as f32;
        if let Some(c) = &mut self.ceiling {
            c.set_limit(v(CEILING) as f32);
        }
    }

    /// Decide on each channel's reduction from what the bridge last put out.
    /// Clean decides from the sound itself, `ahead` of what is played.
    fn control(&mut self, external_key: [f32; 2], ahead: [f32; 2], t: &mut Telemetry) -> [f32; 2] {
        let heard = if self.clean.is_some() { ahead } else { [self.ch[0].heard, self.ch[1].heard] };
        let mut key = if self.external { external_key } else { heard };
        let mut level = [0f32; 2];
        for c in 0..2 {
            let mut y = key[c] as f64;
            for (which, filter) in self.filters.iter().enumerate() {
                let Some(co) = filter else { continue };
                for (s, co) in self.svf[c][which].iter_mut().zip(co) {
                    let (low, high) = s.run(co, y);
                    y = if which == 0 { high } else { low };
                }
            }
            key[c] = y as f32;
            let (a, env) = (key[c].abs(), &mut self.ch[c].env);
            *env = if a > *env || self.clean.is_some() { a } else { *env + (a - *env) * self.detect_c };
            if *env < 1e-15 {
                *env = 0.0;
            }
            level[c] = db(*env);
        }
        let top = level[0].max(level[1]);
        t.key = lin(top);
        for c in 0..2 {
            let target = gain_db(level[c] + (top - level[c]) * self.link, self.threshold);
            let s = &mut self.ch[c];
            if let Some(clean) = &mut self.clean {
                s.gr = clean[c].run(target, self.recovery_c, self.auto_recovery.then_some(self.slow_c));
                t.gain_db = t.gain_db.min(s.gr);
                continue;
            }
            s.slow += (target - s.slow) * self.slow_c[(target > s.slow) as usize];
            let goal = if self.auto_recovery { target.min(s.slow) } else { target };
            s.gr += (goal - s.gr) * if goal < s.gr { self.attack_c } else { self.recovery_c };
            if s.gr > -1e-5 {
                s.gr = 0.0;
            }
            t.gain_db = t.gain_db.min(s.gr);
        }
        key
    }

    /// What the diodes change about this sound. Only that is resampled, so an idle bridge is transparent.
    fn bridge(&mut self, w: [f32; 2]) -> [f32; 2] {
        let mut up = self.resampler.up(w);
        let (bend, lean) = (self.level.now, self.lean);
        let tanh_lean = lean.tanh();
        for c in 0..2 {
            let s = &mut self.ch[c];
            let (from, to) = (s.k, lin(-s.gr) - 1.0);
            s.k = to;
            for (i, sub) in up[..self.os].iter_mut().enumerate() {
                let x = sub[c];
                let k = from + (to - from) * (i + 1) as f32 / self.os as f32;
                let plain = x / (1.0 + k);
                let mut y = plain;
                if k > 1e-6 && bend > 1e-3 {
                    y = bridge(x * bend, k, lean, tanh_lean) / bend;
                    // Leaning diodes shift the wave off centre; take that back out.
                    s.dc += (y - plain - s.dc) * self.dc_c;
                    y -= s.dc;
                }
                if i + 1 == self.os {
                    s.heard = y * (1.0 + k);
                }
                sub[c] = y - x;
            }
        }
        self.resampler.down(up)
    }

    pub fn tick(&mut self, x: [f32; 2], external_key: [f32; 2]) -> ([f32; 2], Telemetry) {
        let glide = self.glide;
        // The bend's scale is far from 1, so it glides by proportion.
        let level = self.level.target;
        self.level.now += (level - self.level.now) * glide;
        for s in self.glides().into_iter().take(5) {
            s.next(glide);
        }
        let mut t = Telemetry::default();
        let w = x.map(|s| s * self.drive.now);
        let key = self.control(external_key, w, &mut t);
        let inner = latency(self.fs, false, self.clean.is_some());
        let (played, dry) = (self.driven.run(w, inner), self.dry.run(x, inner));
        t.input = played[0].abs().max(played[1].abs());
        let change = if self.clean.is_some() {
            std::array::from_fn(|c| played[c] * (lin(self.ch[c].gr) - 1.0))
        } else {
            self.bridge(w)
        };

        let mut out: [f32; 2] = std::array::from_fn(|c| {
            let y = dry[c] + (played[c] + change[c] - dry[c]) * self.mix.now;
            let y = y * self.makeup.now;
            y + (key[c] - y) * self.listen.now
        });
        self.caught *= 1.0 - self.recovery_c.min(0.001);
        if let Some(c) = &mut self.ceiling {
            let (y, gain) = c.tick(out);
            out = y;
            self.caught = if gain < 1.0 { self.caught.min(db(gain)) } else if self.caught > -0.01 { 0.0 } else { self.caught };
        }
        let plain = self.untouched.run(x, self.latency);
        let b = self.bypass.now;
        if b == 1.0 {
            t.gain_db = 0.0;
            self.caught = 0.0;
            t.input = plain[0].abs().max(plain[1].abs());
            t.output = t.input;
            return (plain, t);
        }
        for c in 0..2 {
            out[c] += (plain[c] - out[c]) * b;
        }
        t.output = out[0].abs().max(out[1].abs());
        (out, t)
    }
}
