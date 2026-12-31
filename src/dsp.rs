//! Gate engine: sidechain filter -> level detector -> gain computer -> ballistics -> VCA,
//! optionally run at 2x/4x the host rate.

use crate::params::{self as p, Values, DEFS};

/// Audio is delayed by this much whenever lookahead is enabled; the knob then moves the
/// key signal inside that window, so turning it never changes the reported latency.
pub const LOOKAHEAD_MAX_MS: f64 = 10.0;
/// Upward expansion never boosts by more than this, whatever Range says.
pub const UPWARD_MAX_DB: f32 = 24.0;
const FLOOR_DB: f32 = -120.0;

pub fn db(x: f32) -> f32 {
    // ln, not log10: glibc 2.43 gave log10f a new version, which would tie the binary to it
    x.max(1e-6).ln() * (20.0 / std::f32::consts::LN_10)
}
pub fn lin(d: f32) -> f32 {
    (d * (std::f32::consts::LN_10 / 20.0)).exp()
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Style {
    Classic,
    Clean,
    Vocal,
    Guitar,
    Upward,
    Ducking,
}

impl Style {
    pub fn from_index(i: usize) -> Self {
        use Style::*;
        [Classic, Clean, Vocal, Guitar, Upward, Ducking][i.min(5)]
    }
}

struct Voicing {
    rms: bool,
    /// Detector decay (peak) or integration time (RMS).
    detector_ms: f64,
    /// Extra smoothing of the opening, as a fraction of attack: rounds the corners.
    smooth: f64,
}

fn voicing(s: Style) -> Voicing {
    let (rms, detector_ms, smooth) = match s {
        Style::Classic => (false, 5.0, 0.0),
        Style::Clean => (false, 12.0, 0.25),
        Style::Vocal => (true, 8.0, 0.3),
        Style::Guitar => (false, 15.0, 0.1),
        Style::Upward => (true, 10.0, 0.2),
        Style::Ducking => (false, 20.0, 0.2),
    };
    Voicing { rms, detector_ms, smooth }
}

/// Static curve. Also used by the GUI, so the drawing is always what is processed.
#[derive(Clone, Copy, Debug)]
pub struct GainCurve {
    pub style: Style,
    pub threshold: f32,
    pub ratio: f32,
    pub range: f32,
    pub knee: f32,
}

impl GainCurve {
    pub fn gain_db(&self, level: f32) -> f32 {
        let above = matches!(self.style, Style::Upward | Style::Ducking);
        let x = if above { level - self.threshold } else { self.threshold - level };
        let half = self.knee * 0.5;
        // Distance past the threshold, eased in quadratically across the knee.
        let past = if x <= -half {
            0.0
        } else if x < half {
            (x + half) * (x + half) / (2.0 * self.knee)
        } else {
            x
        };
        let amount = past * (self.ratio - 1.0);
        match self.style {
            // Stop boosting at 0 dBFS so a low threshold cannot blast the output.
            Style::Upward => amount.min(self.range.min(UPWARD_MAX_DB)).min((-level).max(0.0)),
            _ => -amount.min(self.range),
        }
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Svf {
    s1: f64,
    s2: f64,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct SvfCoef {
    a1: f64,
    a2: f64,
    a3: f64,
    k: f64,
}

impl SvfCoef {
    pub(crate) fn new(freq: f64, q: f64, fs: f64) -> Self {
        let g = (std::f64::consts::PI * freq.min(fs * 0.49) / fs).tan();
        let k = 1.0 / q;
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        Self { a1, a2, a3: g * a2, k }
    }
}

impl SvfCoef {
    /// The band output that goes with these low and high ones, as loud as the low one at the corner.
    pub(crate) fn band(&self, x: f64, low: f64, high: f64) -> f64 {
        (x - low - high) / self.k
    }
}

impl Svf {
    pub(crate) fn run(&mut self, c: &SvfCoef, x: f64) -> (f64, f64) {
        let v3 = x - self.s2;
        let v1 = c.a1 * self.s1 + c.a2 * v3;
        let v2 = self.s2 + c.a2 * self.s1 + c.a3 * v3;
        self.s1 = 2.0 * v1 - self.s1;
        self.s2 = 2.0 * v2 - self.s2;
        if self.s1.abs() < 1e-20 {
            self.s1 = 0.0;
        }
        if self.s2.abs() < 1e-20 {
            self.s2 = 0.0;
        }
        (v2, x - c.k * v1 - v2) // low, high
    }
}

pub(crate) const BUTTER4_Q: [f64; 2] = [0.541_196_1, 1.306_563];

pub(crate) struct Delay {
    buf: Vec<[f32; 2]>,
    pos: usize,
}

impl Delay {
    pub(crate) fn new(max: usize) -> Self {
        Self { buf: vec![[0.0; 2]; max + 1], pos: 0 }
    }
    pub(crate) fn clear(&mut self) {
        self.buf.fill([0.0; 2]);
    }
    pub(crate) fn run(&mut self, x: [f32; 2], delay: usize) -> [f32; 2] {
        let n = self.buf.len();
        self.buf[self.pos] = x;
        let out = self.buf[(self.pos + n - delay.min(n - 1)) % n];
        self.pos = (self.pos + 1) % n;
        out
    }
}

/// Recent samples, newest first, kept contiguous by writing twice.
pub(crate) struct History {
    buf: Vec<f32>,
    n: usize,
    pos: usize,
}

impl History {
    pub(crate) fn new(n: usize) -> Self {
        Self { buf: vec![0.0; 2 * n], n, pos: 0 }
    }
    pub(crate) fn clear(&mut self) {
        self.buf.fill(0.0);
    }
    /// Newest first.
    pub(crate) fn recent(&self) -> &[f32] {
        &self.buf[self.pos..self.pos + self.n]
    }
    pub(crate) fn push(&mut self, x: f32) {
        self.pos = if self.pos == 0 { self.n - 1 } else { self.pos - 1 };
        self.buf[self.pos] = x;
        self.buf[self.pos + self.n] = x;
    }
    fn dot(&self, h: &[f32]) -> f32 {
        h.iter().zip(&self.buf[self.pos..self.pos + self.n]).map(|(a, b)| a * b).sum()
    }
}

/// Linear-phase half-band pair. An up/down round trip delays by `center` low-rate samples.
struct HalfBand {
    even: Vec<f32>,
    odd: Vec<f32>,
    up: [History; 2],
    down_even: [History; 2],
    down_odd: [History; 2],
}

impl HalfBand {
    fn new(center: usize, beta: f64) -> Self {
        let mut h: Vec<f64> = (0..=2 * center)
            .map(|i| {
                let t = i as f64 - center as f64;
                let sinc = if t == 0.0 {
                    0.5
                } else if (i + center) % 2 == 0 {
                    0.0
                } else {
                    (std::f64::consts::FRAC_PI_2 * t).sin() / (std::f64::consts::PI * t)
                };
                let r = t / center as f64;
                sinc * bessel(beta * (1.0 - r * r).max(0.0).sqrt()) / bessel(beta)
            })
            .collect();
        let sum: f64 = h.iter().sum();
        h.iter_mut().for_each(|v| *v /= sum);
        let even: Vec<f32> = h.iter().step_by(2).map(|&v| v as f32).collect();
        let odd: Vec<f32> = h.iter().skip(1).step_by(2).map(|&v| v as f32).collect();
        let (e, o) = (even.len(), odd.len());
        let two = |n: usize| [History::new(n), History::new(n)];
        Self { up: two(e), down_even: two(e), down_odd: two(o), even, odd }
    }
    fn up(&mut self, x: [f32; 2]) -> [[f32; 2]; 2] {
        let mut out = [[0.0; 2]; 2];
        for c in 0..2 {
            self.up[c].push(x[c]);
            out[0][c] = 2.0 * self.up[c].dot(&self.even);
            out[1][c] = 2.0 * self.up[c].dot(&self.odd);
        }
        out
    }
    fn down(&mut self, x: [[f32; 2]; 2]) -> [f32; 2] {
        let mut out = [0.0; 2];
        for c in 0..2 {
            self.down_even[c].push(x[0][c]);
            out[c] = self.down_even[c].dot(&self.even) + self.down_odd[c].dot(&self.odd);
            self.down_odd[c].push(x[1][c]);
        }
        out
    }
}

/// Modified Bessel function of order zero, for Kaiser windows.
pub(crate) fn bessel(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..40 {
        term *= (x / (2.0 * k as f64)).powi(2);
        sum += term;
    }
    sum
}

/// 2x or 4x resampler for one stereo signal.
pub(crate) struct Resampler {
    stages: Vec<HalfBand>,
}

const CENTER_1: usize = 63;
const CENTER_2: usize = 12;

impl Resampler {
    pub(crate) fn new(os: usize) -> Self {
        let mut stages = Vec::new();
        if os >= 2 {
            stages.push(HalfBand::new(CENTER_1, 8.4));
        }
        if os >= 4 {
            stages.push(HalfBand::new(CENTER_2, 9.0));
        }
        Self { stages }
    }
    pub(crate) fn latency(os: usize) -> usize {
        match os {
            1 => 0,
            2 => CENTER_1,
            _ => CENTER_1 + CENTER_2 / 2,
        }
    }
    pub(crate) fn up(&mut self, x: [f32; 2]) -> [[f32; 2]; 4] {
        let mut out = [[0.0; 2]; 4];
        match self.stages.as_mut_slice() {
            [] => out[0] = x,
            [a] => out[..2].copy_from_slice(&a.up(x)),
            [a, b, ..] => {
                let y = a.up(x);
                out[..2].copy_from_slice(&b.up(y[0]));
                out[2..].copy_from_slice(&b.up(y[1]));
            }
        }
        out
    }
    pub(crate) fn down(&mut self, x: [[f32; 2]; 4]) -> [f32; 2] {
        match self.stages.as_mut_slice() {
            [] => x[0],
            [a] => a.down([x[0], x[1]]),
            [a, b, ..] => {
                let y = [b.down([x[0], x[1]]), b.down([x[2], x[3]])];
                a.down(y)
            }
        }
    }
}

/// One-pole glide that lands exactly on its target (keeps bypass bit-exact).
#[derive(Clone, Copy)]
pub(crate) struct Smooth {
    pub now: f32,
    pub target: f32,
}

impl Smooth {
    pub(crate) fn at(v: f32) -> Self {
        Self { now: v, target: v }
    }
    pub(crate) fn next(&mut self, c: f32) -> f32 {
        let diff = self.target - self.now;
        self.now = if diff.abs() < 1e-4 { self.target } else { self.now + diff * c };
        self.now
    }
}

#[derive(Clone, Copy, Default)]
struct Channel {
    env: f32,
    open: bool,
    gain_db: f32,
    gain: f32,
    smooth: f32,
    hold_left: u32,
}

/// Everything that forces a latency change.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Config {
    pub sample_rate: f64,
    pub oversampling: usize,
    pub lookahead: bool,
}

impl Config {
    pub fn from_host_values(sample_rate: f64, v: &Values) -> Self {
        Self {
            sample_rate,
            oversampling: 1 << (DEFS[p::OVERSAMPLING].to_plain(v[p::OVERSAMPLING]) as usize),
            lookahead: DEFS[p::LOOKAHEAD_ON].to_plain(v[p::LOOKAHEAD_ON]) > 0.5,
        }
    }
    fn window(&self) -> usize {
        if self.lookahead { (LOOKAHEAD_MAX_MS * 0.001 * self.sample_rate).round() as usize } else { 0 }
    }
    pub fn latency(&self) -> u32 {
        (self.window() + Resampler::latency(self.oversampling)) as u32
    }
}

/// What the display needs, per host-rate sample. Linear peaks, gain in dB.
#[derive(Clone, Copy, Default, Debug)]
pub struct Telemetry {
    pub input: f32,
    pub output: f32,
    pub key: f32,
    pub gain_db: f32,
}

pub struct Engine {
    cfg: Config,
    fs: f64,
    window: usize,
    // settings
    curve: GainCurve,
    voicing: Voicing,
    hysteresis: f32,
    attack_c: f32,
    release_rate: f32,
    smooth_c: f32,
    det_c: f32,
    hold: u32,
    key_delay: usize,
    external: bool,
    link: f32,
    channels: usize,
    hp: Option<[SvfCoef; 2]>,
    lp: Option<[SvfCoef; 2]>,
    filter_freqs: (f64, f64),
    // smoothed at host rate
    glide: f32,
    input: Smooth,
    output: Smooth,
    mix: Smooth,
    key_gain: Smooth,
    bypass: Smooth,
    listen: Smooth,
    // state
    ch: [Channel; 2],
    hp_s: [[Svf; 2]; 2],
    lp_s: [[Svf; 2]; 2],
    audio_delay: Delay,
    key_line: Delay,
    main_rs: Resampler,
    key_rs: Resampler,
}

pub(crate) fn pole(ms: f64, fs: f64) -> f32 {
    (1.0 - (-1.0 / (ms * 0.001 * fs).max(1e-3)).exp()) as f32
}

impl Engine {
    pub fn new(cfg: Config, host_values: &Values) -> Self {
        let fs = cfg.sample_rate * cfg.oversampling as f64;
        let window = cfg.window() * cfg.oversampling;
        let mut e = Self {
            cfg,
            fs,
            window,
            curve: GainCurve { style: Style::Classic, threshold: 0.0, ratio: 1.0, range: 0.0, knee: 0.0 },
            voicing: voicing(Style::Classic),
            hysteresis: 0.0,
            attack_c: 1.0,
            release_rate: 1.0,
            smooth_c: 1.0,
            det_c: 1.0,
            hold: 0,
            key_delay: 0,
            external: false,
            link: 1.0,
            channels: 0,
            hp: None,
            lp: None,
            filter_freqs: (0.0, 0.0),
            glide: pole(8.0, cfg.sample_rate),
            input: Smooth::at(1.0),
            output: Smooth::at(1.0),
            mix: Smooth::at(1.0),
            key_gain: Smooth::at(1.0),
            bypass: Smooth::at(0.0),
            listen: Smooth::at(0.0),
            ch: [Channel::default(); 2],
            hp_s: Default::default(),
            lp_s: Default::default(),
            audio_delay: Delay::new(window),
            key_line: Delay::new(window),
            main_rs: Resampler::new(cfg.oversampling),
            key_rs: Resampler::new(cfg.oversampling),
        };
        e.set_params(host_values);
        e.reset();
        e
    }

    /// What a sound gains that is left alone.
    pub fn gain(&self) -> f32 {
        self.input.now * self.output.now
    }
    pub fn config(&self) -> Config {
        self.cfg
    }

    /// Clear all history without allocating.
    pub fn reset(&mut self) {
        let rest = if self.curve.style == Style::Ducking { 0.0 } else { self.curve.gain_db(FLOOR_DB) };
        let g = lin(rest);
        self.ch = [Channel { env: 0.0, open: false, gain_db: rest, gain: g, smooth: g, hold_left: 0 }; 2];
        self.hp_s = Default::default();
        self.lp_s = Default::default();
        self.audio_delay.clear();
        self.key_line.clear();
        for rs in [&mut self.main_rs, &mut self.key_rs] {
            for s in &mut rs.stages {
                for h in s.up.iter_mut().chain(&mut s.down_even).chain(&mut s.down_odd) {
                    h.buf.fill(0.0);
                }
            }
        }
        for s in [
            &mut self.input, &mut self.output, &mut self.mix, &mut self.key_gain, &mut self.bypass, &mut self.listen,
        ] {
            s.now = s.target;
        }
    }

    pub fn set_params(&mut self, host: &Values) {
        let v = |i: usize| DEFS[i].to_plain(host[i]);
        let style = Style::from_index(v(p::STYLE) as usize);
        self.curve = GainCurve {
            style,
            threshold: v(p::THRESHOLD) as f32,
            ratio: v(p::RATIO) as f32,
            range: v(p::RANGE) as f32,
            knee: v(p::KNEE) as f32,
        };
        self.voicing = voicing(style);
        self.hysteresis = v(p::HYSTERESIS) as f32;
        // Attack and release are the time taken to cover 90 % of the way.
        const T90: f64 = std::f64::consts::LN_10;
        let attack = v(p::ATTACK);
        self.attack_c = pole(attack / T90, self.fs);
        self.release_rate = (T90 / (v(p::RELEASE) * 0.001 * self.fs)) as f32;
        self.smooth_c = if self.voicing.smooth > 0.0 { pole(attack * self.voicing.smooth, self.fs) } else { 1.0 };
        self.det_c = pole(self.voicing.detector_ms, self.fs);
        self.hold = (v(p::HOLD) * 0.001 * self.fs) as u32;
        let ahead = (v(p::LOOKAHEAD) * 0.001 * self.fs).round() as usize;
        self.key_delay = self.window.saturating_sub(ahead);
        self.external = v(p::KEY_SOURCE) > 0.5;
        self.link = (v(p::LINK) * 0.01) as f32;
        self.channels = v(p::CHANNELS) as usize;
        let freqs = (v(p::KEY_HP), v(p::KEY_LP));
        if freqs != self.filter_freqs {
            self.filter_freqs = freqs;
            let make = |f: f64| BUTTER4_Q.map(|q| SvfCoef::new(f, q, self.fs));
            self.hp = (freqs.0 > DEFS[p::KEY_HP].min * 1.001).then(|| make(freqs.0));
            self.lp = (freqs.1 < DEFS[p::KEY_LP].max * 0.999).then(|| make(freqs.1));
        }
        self.input.target = lin(v(p::INPUT) as f32);
        self.output.target = lin(v(p::OUTPUT) as f32);
        self.mix.target = (v(p::MIX) * 0.01) as f32;
        self.key_gain.target = lin(v(p::KEY_GAIN) as f32);
        self.bypass.target = v(p::BYPASS) as f32;
        self.listen.target = v(p::KEY_LISTEN) as f32;
    }

    /// Process one host-rate frame.
    pub fn tick(&mut self, input: [f32; 2], external_key: [f32; 2]) -> ([f32; 2], Telemetry) {
        let clean = |x: [f32; 2]| x.map(|s| if s.is_finite() { s } else { 0.0 });
        let c = self.glide;
        for s in [
            &mut self.input, &mut self.output, &mut self.mix, &mut self.key_gain, &mut self.bypass, &mut self.listen,
        ] {
            s.next(c);
        }
        let mut frames = self.main_rs.up(clean(input));
        // Always run, so switching the source never replays stale audio.
        let keys = self.key_rs.up(clean(external_key));
        let mut t = Telemetry { gain_db: 0.0, ..Default::default() };
        for i in 0..self.cfg.oversampling {
            frames[i] = self.core(frames[i], keys[i], &mut t);
        }
        let out = self.main_rs.down(frames);
        t.output = out[0].abs().max(out[1].abs());
        (out, t)
    }

    fn core(&mut self, x: [f32; 2], ext: [f32; 2], t: &mut Telemetry) -> [f32; 2] {
        let ms = self.channels != 0;
        let encode = |s: [f32; 2]| if ms { [(s[0] + s[1]) * 0.5, (s[0] - s[1]) * 0.5] } else { s };
        let decode = |s: [f32; 2]| if ms { [s[0] + s[1], s[0] - s[1]] } else { s };
        let active = [self.channels != 2, self.channels != 1];

        // Key path
        let src = if self.external { ext } else { x.map(|s| s * self.input.now) };
        let mut key = encode(src).map(|s| s * self.key_gain.now);
        for c in 0..2 {
            let mut y = key[c] as f64;
            if let Some(co) = &self.hp {
                for (s, co) in self.hp_s[c].iter_mut().zip(co) {
                    y = s.run(co, y).1;
                }
            }
            if let Some(co) = &self.lp {
                for (s, co) in self.lp_s[c].iter_mut().zip(co) {
                    y = s.run(co, y).0;
                }
            }
            key[c] = y as f32;
        }
        let heard = key;
        let key = self.key_line.run(key, self.key_delay);

        // Detector
        let mut level = [FLOOR_DB; 2];
        for c in 0..2 {
            let env = &mut self.ch[c].env;
            let peak = if self.voicing.rms {
                *env += (key[c] * key[c] - *env) * self.det_c;
                (*env * 2.0).sqrt() // a sine reads its peak level, like the peak detectors
            } else {
                let a = key[c].abs();
                *env = if a > *env { a } else { *env + (a - *env) * self.det_c };
                *env
            };
            if *env < 1e-15 {
                *env = 0.0;
            }
            level[c] = db(peak);
        }
        if !ms {
            let top = level[0].max(level[1]);
            level = level.map(|l| l + (top - l) * self.link);
        }

        let mut gain = [1.0f32; 2];
        for c in 0..2 {
            if active[c] {
                gain[c] = self.ballistics(c, level[c]);
                t.key = t.key.max(lin(level[c]));
                if self.ch[c].gain_db.abs() > t.gain_db.abs() {
                    t.gain_db = self.ch[c].gain_db;
                }
            }
        }

        // Audio path. Dry and wet share the delay, so Mix is a pure gain blend.
        let dry = self.audio_delay.run(x, self.window);
        let b = self.bypass.now;
        if b == 1.0 {
            t.gain_db = 0.0;
            t.input = t.input.max(dry[0].abs()).max(dry[1].abs());
            return dry;
        }
        let ingained = dry.map(|s| s * self.input.now);
        t.input = t.input.max(ingained[0].abs()).max(ingained[1].abs());
        let mut wet = encode(ingained);
        for c in 0..2 {
            wet[c] *= 1.0 + self.mix.now * (gain[c] - 1.0);
        }
        let wet = decode(wet);
        let heard = decode([if active[0] { heard[0] } else { 0.0 }, if active[1] { heard[1] } else { 0.0 }]);
        let mut out = [0.0; 2];
        for c in 0..2 {
            let y = (wet[c] + (heard[c] - wet[c]) * self.listen.now) * self.output.now;
            out[c] = y + (dry[c] - y) * b;
        }
        out
    }

    fn ballistics(&mut self, c: usize, level: f32) -> f32 {
        let s = &mut self.ch[c];
        if level > self.curve.threshold {
            s.open = true;
        } else if level < self.curve.threshold - self.hysteresis {
            s.open = false;
        }
        let shift = if s.open { self.hysteresis } else { 0.0 };
        let target = if self.curve.style == Style::Upward {
            // Shift only the threshold, not the 0 dBFS ceiling.
            GainCurve { threshold: self.curve.threshold - shift, ..self.curve }.gain_db(level)
        } else {
            self.curve.gain_db(level + shift)
        };

        // "Attack" is the direction a loud key pushes the gain: up, except when ducking.
        let dir = if self.curve.style == Style::Ducking { -1.0 } else { 1.0 };
        let ahead = (target - s.gain_db) * dir;
        if ahead >= 0.0 {
            s.hold_left = self.hold;
            if ahead > 1e-3 {
                // Opening in linear gain gives a fast, natural edge.
                s.gain += (lin(target) - s.gain) * self.attack_c;
                s.gain_db = db(s.gain);
            }
        } else if s.hold_left > 0 {
            s.hold_left -= 1;
        } else {
            // Closing in dB sounds like a natural decay.
            let shape = match self.curve.style {
                // Linger over small dips, let go properly in real pauses.
                Style::Vocal => 1.0 / (1.0 + 2.0 * (ahead / 12.0).exp()),
                // Leave the top of the sustain alone, then speed up into the noise.
                Style::Guitar => 0.6 + 1.2 * (-s.gain_db / 40.0).clamp(0.0, 1.0),
                _ => 1.0,
            };
            s.gain_db += (target - s.gain_db) * (self.release_rate * shape).min(1.0);
            s.gain = lin(s.gain_db);
        }
        s.smooth += (s.gain - s.smooth) * self.smooth_c;
        s.smooth
    }
}
