//! Compressor: filtered key -> detector -> soft-knee curve -> ballistics in dB -> gain.

use crate::dsp::{db, lin, pole, Delay, Smooth, Svf, SvfCoef, Telemetry, BUTTER4_Q};
use crate::params::{choice, d, structural, Curve, Def, Unit, Values, ONOFF};

pub const STYLE: usize = 0;
pub const THRESHOLD: usize = 1;
pub const RATIO: usize = 2;
pub const KNEE: usize = 3;
pub const RANGE: usize = 4;
pub const ATTACK: usize = 5;
pub const RELEASE: usize = 6;
pub const AUTO_RELEASE: usize = 7;
pub const LOOKAHEAD: usize = 8;
pub const KEY_SOURCE: usize = 9;
pub const KEY_HP: usize = 10;
pub const KEY_LP: usize = 11;
pub const KEY_LISTEN: usize = 12;
pub const LINK: usize = 13;
pub const OUTPUT: usize = 14;
pub const AUTO_GAIN: usize = 15;
pub const MIX: usize = 16;
pub const BYPASS: usize = 17;

pub const STYLES: &[&str] = &["Clean", "Punch", "Glue", "Opto", "Vari"];
pub const LOOKAHEADS: &[&str] = &["Off", "1 ms", "3 ms", "5 ms"];

pub static DEFS: [Def; 18] = [
    choice("Style", "Compressor", STYLES, 0.0),
    d("Threshold", "Compressor", -80.0, 0.0, -18.0, Curve::Linear, Unit::Db),
    d("Ratio", "Compressor", 1.0, 100.0, 4.0, Curve::Log, Unit::CompRatio),
    d("Knee", "Compressor", 0.0, 40.0, 6.0, Curve::Linear, Unit::Db),
    d("Range", "Compressor", 0.0, 60.0, 60.0, Curve::Linear, Unit::Db),
    d("Attack", "Time", 0.05, 250.0, 10.0, Curve::Log, Unit::Ms),
    d("Release", "Time", 5.0, 2500.0, 120.0, Curve::Log, Unit::Ms),
    choice("Auto Release", "Time", ONOFF, 0.0),
    structural(choice("Lookahead", "Time", LOOKAHEADS, 0.0)),
    choice("Key Source", "Sidechain", &["Internal", "External"], 0.0),
    d("Key High-pass", "Sidechain", 20.0, 20000.0, 20.0, Curve::Log, Unit::HpHz),
    d("Key Low-pass", "Sidechain", 20.0, 20000.0, 20000.0, Curve::Log, Unit::LpHz),
    choice("Key Listen", "Sidechain", ONOFF, 0.0),
    d("Stereo Link", "Sidechain", 0.0, 100.0, 100.0, Curve::Linear, Unit::Percent),
    d("Output", "Output", -24.0, 24.0, 0.0, Curve::Linear, Unit::SignedDb),
    choice("Auto Gain", "Output", ONOFF, 0.0),
    d("Mix", "Output", 0.0, 100.0, 100.0, Curve::Linear, Unit::Percent),
    choice("Bypass", "Output", ONOFF, 0.0),
];

/// Static curve, shared with the display.
#[derive(Clone, Copy, Debug)]
pub struct CompCurve {
    pub style: usize,
    pub threshold: f32,
    pub ratio: f32,
    pub knee: f32,
    pub range: f32,
}

impl CompCurve {
    pub fn from_values(v: &dyn Fn(usize) -> f64) -> Self {
        Self {
            style: v(STYLE) as usize,
            threshold: v(THRESHOLD) as f32,
            ratio: v(RATIO) as f32,
            knee: v(KNEE) as f32,
            range: v(RANGE) as f32,
        }
    }
    /// Always zero or negative.
    pub fn gain_db(&self, level: f32) -> f32 {
        let knee = self.knee + voicing(self.style).knee;
        let (x, half) = (level - self.threshold, knee * 0.5);
        let past = if x <= -half {
            return 0.0;
        } else if x < half {
            (x + half) * (x + half) / (2.0 * knee)
        } else {
            x
        };
        // Vari: the ratio itself climbs with level, as the bias of a valve does.
        let past = if self.style == 4 { past * past / (past + 8.0) } else { past };
        -(past * (1.0 - 1.0 / self.ratio)).min(self.range)
    }
    /// Half of what a full-scale signal loses: a usual, moderate estimate.
    pub fn auto_gain_db(&self) -> f32 {
        -0.5 * self.gain_db(0.0)
    }
}

struct Voicing {
    rms: bool,
    detector_ms: f64,
    /// Added to the Knee control.
    knee: f32,
    /// Rounds off the attack so that the first milliseconds get through.
    smooth: f64,
}

fn voicing(style: usize) -> Voicing {
    let (rms, detector_ms, knee, smooth) = match style {
        0 => (false, 6.0, 0.0, 0.0),
        1 => (true, 3.0, 0.0, 0.6),
        2 => (true, 10.0, 6.0, 0.2),
        3 => (true, 15.0, 10.0, 0.3),
        _ => (true, 8.0, 8.0, 0.1),
    };
    Voicing { rms, detector_ms, knee, smooth }
}

#[derive(Clone, Copy, Default)]
struct Channel {
    env: f32,
    /// Follows sustained reduction; what auto release falls back to.
    slow: f32,
    gr: f32,
    smooth: f32,
}

pub fn window(sample_rate: f64, host: &Values) -> usize {
    let ms = [0.0, 1.0, 3.0, 5.0][(host[LOOKAHEAD] as usize).min(3)];
    (ms * 0.001 * sample_rate).round() as usize
}

pub struct Comp {
    fs: f64,
    window: usize,
    curve: CompCurve,
    rms: bool,
    det_c: f32,
    attack_c: f32,
    release_c: f32,
    smooth_c: f32,
    auto_release: bool,
    slow_c: [f32; 2],
    external: bool,
    link: f32,
    filters: [Option<[SvfCoef; 2]>; 2],
    freqs: (f64, f64),
    glide: f32,
    output: Smooth,
    mix: Smooth,
    listen: Smooth,
    bypass: Smooth,
    ch: [Channel; 2],
    svf: [[[Svf; 2]; 2]; 2],
    delay: Delay,
}

impl Comp {
    pub fn new(fs: f64, host: &Values) -> Self {
        let window = window(fs, host);
        let mut c = Self {
            fs,
            window,
            curve: CompCurve { style: 0, threshold: 0.0, ratio: 1.0, knee: 0.0, range: 0.0 },
            rms: false,
            det_c: 1.0,
            attack_c: 1.0,
            release_c: 1.0,
            smooth_c: 1.0,
            auto_release: false,
            slow_c: [pole(200.0, fs), pole(1200.0, fs)],
            external: false,
            link: 1.0,
            filters: [None, None],
            freqs: (0.0, 0.0),
            glide: pole(8.0, fs),
            output: Smooth::at(1.0),
            mix: Smooth::at(1.0),
            listen: Smooth::at(0.0),
            bypass: Smooth::at(0.0),
            ch: Default::default(),
            svf: Default::default(),
            delay: Delay::new(window),
        };
        c.set_params(host);
        c.reset();
        c
    }
    /// What a sound gains that is left alone.
    pub fn gain(&self) -> f32 {
        1.0 + (self.output.now - 1.0) * self.mix.now
    }
    pub fn latency(&self) -> usize {
        self.window
    }
    pub fn reset(&mut self) {
        self.ch = Default::default();
        self.svf = Default::default();
        self.delay.clear();
        for s in [&mut self.output, &mut self.mix, &mut self.listen, &mut self.bypass] {
            s.now = s.target;
        }
    }
    pub fn set_params(&mut self, host: &Values) {
        let v = |i: usize| DEFS[i].to_plain(host[i]);
        const T90: f64 = std::f64::consts::LN_10;
        self.curve = CompCurve::from_values(&v);
        let voice = voicing(self.curve.style);
        self.rms = voice.rms;
        self.det_c = pole(voice.detector_ms, self.fs);
        self.attack_c = pole(v(ATTACK) / T90, self.fs);
        self.release_c = pole(v(RELEASE) / T90, self.fs);
        self.smooth_c =
            if voice.smooth > 0.0 { pole((v(ATTACK) * voice.smooth / T90).min(20.0), self.fs) } else { 1.0 };
        self.auto_release = v(AUTO_RELEASE) > 0.5;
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
        let auto = if v(AUTO_GAIN) > 0.5 { self.curve.auto_gain_db() } else { 0.0 };
        self.output.target = lin(v(OUTPUT) as f32 + auto);
        self.mix.target = (v(MIX) * 0.01) as f32;
        self.listen.target = v(KEY_LISTEN) as f32;
        self.bypass.target = v(BYPASS) as f32;
    }

    pub fn tick(&mut self, x: [f32; 2], external_key: [f32; 2]) -> ([f32; 2], Telemetry) {
        for s in [&mut self.output, &mut self.mix, &mut self.listen, &mut self.bypass] {
            s.next(self.glide);
        }
        let mut key = if self.external { external_key } else { x };
        for (c, k) in key.iter_mut().enumerate() {
            let mut y = *k as f64;
            for (which, filter) in self.filters.iter().enumerate() {
                let Some(co) = filter else { continue };
                for (s, co) in self.svf[c][which].iter_mut().zip(co) {
                    let (low, high) = s.run(co, y);
                    y = if which == 0 { high } else { low };
                }
            }
            *k = y as f32;
        }

        let mut level = [0f32; 2];
        for c in 0..2 {
            let env = &mut self.ch[c].env;
            let peak = if self.rms {
                *env += (key[c] * key[c] - *env) * self.det_c;
                (*env * 2.0).sqrt() // a sine reads its peak level, like the peak detector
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
        let top = level[0].max(level[1]);
        let mut t = Telemetry { key: lin(top), ..Default::default() };
        let mut gain = [1f32; 2];
        for c in 0..2 {
            let target = self.curve.gain_db(level[c] + (top - level[c]) * self.link);
            let s = &mut self.ch[c];
            s.slow += (target - s.slow) * self.slow_c[(target > s.slow) as usize];
            let goal = if self.auto_release { target.min(s.slow) } else { target };
            let speed = if goal < s.gr {
                self.attack_c
            } else if self.curve.style == 3 {
                // Opto: quick at first, then lingering over the last few dB.
                self.release_c * (0.25 + (-s.gr / 12.0).clamp(0.0, 1.0))
            } else {
                self.release_c
            };
            s.gr += (goal - s.gr) * speed.min(1.0);
            s.smooth += (s.gr - s.smooth) * self.smooth_c;
            if s.smooth > -1e-5 {
                s.smooth = 0.0;
            }
            gain[c] = lin(s.smooth);
            t.gain_db = t.gain_db.min(s.smooth);
        }

        let dry = self.delay.run(x, self.window);
        t.input = dry[0].abs().max(dry[1].abs());
        let b = self.bypass.now;
        if b == 1.0 {
            t.gain_db = 0.0;
            t.output = t.input;
            return (dry, t);
        }
        let mut out = [0f32; 2];
        for c in 0..2 {
            let wet = dry[c] * gain[c] * self.output.now;
            let y = dry[c] + (wet - dry[c]) * self.mix.now;
            let y = y + (key[c] - y) * self.listen.now;
            out[c] = y + (dry[c] - y) * b;
        }
        t.output = out[0].abs().max(out[1].abs());
        (out, t)
    }
}
