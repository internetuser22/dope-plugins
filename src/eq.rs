//! Eight-band equaliser. Any bell or shelf can also move with the level of its own band.

use crate::dsp::{db, lin, pole, Smooth, Telemetry, BUTTER4_Q};
use crate::params::{choice, d, indexed, Curve, Def, Unit, Values, ONOFF};
use crate::rack::Module;
use std::f64::consts::PI;
use std::sync::OnceLock;

pub const BANDS: usize = 8;
pub const PER_BAND: usize = 8;
// Within a band
pub const ON: usize = 0;
pub const SHAPE: usize = 1;
pub const FREQ: usize = 2;
pub const GAIN: usize = 3;
pub const Q: usize = 4;
pub const PLACE: usize = 5;
pub const DYNAMIC: usize = 6;
pub const THRESHOLD: usize = 7;
// After the bands
pub const OUTPUT: usize = BANDS * PER_BAND;
pub const BYPASS: usize = OUTPUT + 1;
pub const COUNT: usize = BYPASS + 1;
// Added later, so they follow everything else: attack and release, band by band
pub const ATTACK: usize = COUNT;
pub const RELEASE: usize = COUNT + 1;
pub const PER_BAND_TIMES: usize = 2;

pub const SHAPES: &[&str] = &["Bell", "Low Shelf", "High Shelf", "High Pass", "Low Pass", "Notch"];
pub const PLACES: &[&str] = &["Stereo", "Mid", "Side"];
pub const MAX_GAIN: f64 = 18.0;

pub fn defs() -> &'static [Def] {
    static DEFS: OnceLock<Vec<Def>> = OnceLock::new();
    DEFS.get_or_init(|| {
        let mut defs = Vec::new();
        for (b, f) in [40.0, 100.0, 250.0, 600.0, 1500.0, 3500.0, 8000.0, 14000.0].into_iter().enumerate() {
            for def in [
                choice("On", "Band", ONOFF, 0.0),
                choice("Shape", "Band", SHAPES, 0.0),
                d("Frequency", "Band", 20.0, 20000.0, f, Curve::Log, Unit::Hz),
                d("Gain", "Band", -MAX_GAIN, MAX_GAIN, 0.0, Curve::Linear, Unit::SignedDb),
                d("Q", "Band", 0.1, 20.0, 1.0, Curve::Log, Unit::None),
                choice("Placement", "Band", PLACES, 0.0),
                d("Dynamic", "Band", -MAX_GAIN, MAX_GAIN, 0.0, Curve::Linear, Unit::SignedDb),
                d("Threshold", "Band", -80.0, 0.0, -30.0, Curve::Linear, Unit::Db),
            ] {
                defs.push(indexed(def, &format!("Band {} ", b + 1), &format!("Band {}", b + 1)));
            }
        }
        defs.push(d("Output", "Output", -24.0, 24.0, 0.0, Curve::Linear, Unit::SignedDb));
        defs.push(choice("Bypass", "Output", ONOFF, 0.0));
        defs
    })
}

/// Attack and release of each band's dynamics.
pub fn times() -> Vec<Def> {
    let band = |b: usize| {
        [
            d("Attack", "Band", 0.5, 250.0, 11.5, Curve::Log, Unit::Ms),
            d("Release", "Band", 10.0, 2500.0, 207.0, Curve::Log, Unit::Ms),
        ]
        .map(|def| indexed(def, &format!("Band {} ", b + 1), &format!("Band {}", b + 1)))
    };
    (0..BANDS).flat_map(band).collect()
}

/// One state-variable section: y = m0 x + m1 band + m2 low.
#[derive(Clone, Copy, Default, Debug)]
pub struct Section {
    g: f64,
    k: f64,
    a: [f64; 3],
    m: [f64; 3],
}

impl Section {
    fn new(f: f64, fs: f64, stretch: f64, k: f64, m: [f64; 3]) -> Self {
        let g = (PI * f.min(fs * 0.49) / fs).tan() * stretch;
        let a1 = 1.0 / (1.0 + g * (g + k));
        Self { g, k, a: [a1, g * a1, g * g * a1], m }
    }
    /// Squared magnitude at `f`, exactly as processed.
    fn power(&self, f: f64, fs: f64) -> f64 {
        let w = (PI * f.min(fs * 0.4999) / fs).tan() / self.g;
        // At s = jw, over the common denominator 1 - w^2 + jkw
        let (re, im) = (1.0 - w * w, self.k * w);
        let (nre, nim) = (self.m[0] * re + self.m[2], self.m[0] * im + self.m[1] * w);
        (nre * nre + nim * nim) / (re * re + im * im).max(1e-30)
    }
    pub(crate) fn approach(&mut self, goal: &Self, part: f64) {
        for (v, g) in self.a.iter_mut().zip(goal.a).chain(self.m.iter_mut().zip(goal.m)) {
            *v += (g - *v) * part;
        }
    }
    pub(crate) fn output(&self, s: &mut [f64; 2], x: f64) -> f64 {
        let y = self.run(s, x);
        // Exactly x while the section is flat
        x * self.m[0] + (self.m[1] * y[1] + self.m[2] * y[2])
    }
    fn run(&self, s: &mut [f64; 2], x: f64) -> [f64; 3] {
        let v3 = x - s[1];
        let v1 = self.a[0] * s[0] + self.a[1] * v3;
        let v2 = s[1] + self.a[1] * s[0] + self.a[2] * v3;
        *s = [2.0 * v1 - s[0], 2.0 * v2 - s[1]];
        for s in s {
            if s.abs() < 1e-20 {
                *s = 0.0;
            }
        }
        [x, v1, v2]
    }
}

/// The band's filter; a single-section shape leaves the second one neutral.
pub fn sections(shape: usize, f: f64, gain: f64, q: f64, fs: f64) -> ([Section; 2], usize) {
    let a = 10f64.powf(gain / 40.0);
    let one = |s: Section| ([s, s], 1);
    match shape {
        0 => {
            let k = 1.0 / (q * a);
            one(Section::new(f, fs, 1.0, k, [1.0, k * (a * a - 1.0), 0.0]))
        }
        1 | 2 => {
            let k = std::f64::consts::SQRT_2 / q; // Q 1 is the steepest shelf without a bump
            if shape == 1 {
                one(Section::new(f, fs, 1.0 / a.sqrt(), k, [1.0, k * (a - 1.0), a * a - 1.0]))
            } else {
                one(Section::new(f, fs, a.sqrt(), k, [a * a, k * (1.0 - a) * a, 1.0 - a * a]))
            }
        }
        3 | 4 => {
            // 24 dB per octave; Q 1 is the flat Butterworth response.
            let make = |q: f64| {
                let k = 1.0 / q;
                Section::new(f, fs, 1.0, k, if shape == 3 { [1.0, -k, -1.0] } else { [0.0, 0.0, 1.0] })
            };
            ([make(BUTTER4_Q[0]), make(BUTTER4_Q[1] * q)], 2)
        }
        _ => {
            let k = 1.0 / q;
            one(Section::new(f, fs, 1.0, k, [1.0, -k, 0.0]))
        }
    }
}

pub fn magnitude_db(sections: &[Section], f: f64, fs: f64) -> f64 {
    sections.iter().map(|s| 10.0 * s.power(f, fs).max(1e-12).log10()).sum()
}

pub fn has_gain(shape: usize) -> bool {
    shape < 3
}

const CONTROL_STEP: u32 = 16;

struct Band {
    shape: usize,
    place: usize,
    wanted: (usize, usize),
    /// ln(frequency), gain, ln(q)
    now: [f64; 3],
    target: [f64; 3],
    dynamic: f64,
    threshold: f64,
    moved: f64,
    env: f64,
    stale: bool,
    mix: Smooth,
    on: f32,
    detector: Section,
    detector_state: [[f64; 2]; 2],
    sections: [Section; 2],
    /// Where the filter is heading, one control step from now.
    goal: [Section; 2],
    moving: bool,
    jump: bool,
    count: usize,
    state: [[[f64; 2]; 2]; 2],
    attack: f64,
    release: f64,
    fall: f64,
}

impl Band {
    fn new() -> Self {
        Self {
            shape: 0,
            place: 0,
            wanted: (0, 0),
            now: [0.0; 3],
            target: [0.0; 3],
            dynamic: 0.0,
            threshold: 0.0,
            attack: 1.0,
            release: 1.0,
            fall: 1.0,
            moved: 0.0,
            env: 0.0,
            stale: true,
            mix: Smooth::at(0.0),
            on: 0.0,
            detector: Section::default(),
            detector_state: Default::default(),
            sections: Default::default(),
            goal: Default::default(),
            moving: false,
            jump: true,
            count: 1,
            state: Default::default(),
        }
    }
    fn active(&self) -> bool {
        self.mix.now != 0.0 || self.on != 0.0
    }
    fn clear(&mut self) {
        self.state = Default::default();
        self.detector_state = Default::default();
        (self.env, self.moved) = (0.0, 0.0);
        self.now = self.target;
        (self.stale, self.jump) = (true, true);
    }
    fn control(&mut self, fs: f64, glide: f64, attack: f64, release: f64) {
        if self.wanted != (self.shape, self.place) {
            // Switch only while faded out.
            self.mix.target = 0.0;
            if self.mix.now == 0.0 {
                (self.shape, self.place) = self.wanted;
                self.clear();
            }
        } else {
            self.mix.target = self.on;
        }
        for (now, &target) in self.now.iter_mut().zip(&self.target) {
            if *now != target {
                *now = if (target - *now).abs() < 1e-5 { target } else { *now + (target - *now) * glide };
                self.stale = true;
            }
        }
        let goal = if self.dynamic != 0.0 && has_gain(self.shape) {
            let over = (db(self.env as f32) as f64 - self.threshold).max(0.0) * 0.75;
            over.min(self.dynamic.abs()) * self.dynamic.signum()
        } else {
            0.0
        };
        if goal != self.moved {
            let c = if goal.abs() > self.moved.abs() { attack } else { release };
            self.moved = if (goal - self.moved).abs() < 1e-4 { goal } else { self.moved + (goal - self.moved) * c };
            self.stale = true;
        }
        if self.moving {
            self.sections = self.goal; // land exactly
            self.moving = false;
        }
        if self.stale {
            self.stale = false;
            let (f, q) = (self.now[0].exp(), self.now[2].exp());
            (self.goal, self.count) = sections(self.shape, f, self.now[1] + self.moved, q, fs);
            if std::mem::take(&mut self.jump) {
                self.sections = self.goal;
            } else {
                self.moving = true;
            }
            // Listen where the band works: around a bell, below or above a shelf.
            let q = q.max(0.5);
            let m = match self.shape {
                1 => [0.0, 0.0, 1.0],
                2 => [1.0, -std::f64::consts::SQRT_2, -1.0],
                _ => [0.0, 1.0 / q, 0.0],
            };
            let k = if self.shape == 0 { 1.0 / q } else { std::f64::consts::SQRT_2 };
            self.detector = Section::new(f, fs, 1.0, k, m);
        }
    }
    fn run(&mut self, x: [f64; 2], fall: f64, glide: f32, left: u32) -> [f64; 2] {
        let mix = self.mix.next(glide) as f64;
        if self.moving {
            // Glide between control steps; jumping would be heard as a buzz.
            for (s, goal) in self.sections[..self.count].iter_mut().zip(&self.goal) {
                s.approach(goal, 1.0 / left as f64);
            }
        }
        let coded = self.place != 0;
        let mut s = if coded { [(x[0] + x[1]) * 0.5, (x[0] - x[1]) * 0.5] } else { x };
        let sides = [0..2, 0..1, 1..2][self.place].clone();
        if self.dynamic != 0.0 {
            let mut peak = 0f64;
            for c in sides.clone() {
                let v = self.detector.run(&mut self.detector_state[c], s[c]);
                peak = peak.max((0..3).map(|i| v[i] * self.detector.m[i]).sum::<f64>().abs());
            }
            self.env = if peak > self.env { peak } else { self.env + (peak - self.env) * fall };
        }
        for c in sides {
            let mut y = s[c];
            for (section, state) in self.sections[..self.count].iter().zip(&mut self.state[c]) {
                let v = section.run(state, y);
                y = (0..3).map(|i| v[i] * section.m[i]).sum();
            }
            s[c] += (y - s[c]) * mix;
        }
        if coded { [s[0] + s[1], s[0] - s[1]] } else { s }
    }
}

pub struct Eq {
    fs: f64,
    bands: [Band; BANDS],
    step: u32,
    glide: f32,
    control_glide: f64,
    output: Smooth,
    bypass: Smooth,
}

impl Eq {
    pub fn new(fs: f64, host: &Values) -> Self {
        let step = |ms: f64| pole(ms, fs / CONTROL_STEP as f64) as f64;
        let mut e = Self {
            fs,
            bands: std::array::from_fn(|_| Band::new()),
            step: 0,
            glide: pole(5.0, fs),
            control_glide: step(8.0),
            output: Smooth::at(1.0),
            bypass: Smooth::at(0.0),
        };
        e.set_params(host);
        e.reset();
        e
    }
    pub fn reset(&mut self) {
        for b in &mut self.bands {
            (b.shape, b.place) = b.wanted;
            b.clear();
            b.mix = Smooth::at(b.on);
        }
        self.step = 0;
        self.output.now = self.output.target;
        self.bypass.now = self.bypass.target;
    }
    pub fn set_params(&mut self, host: &Values) {
        const T90: f64 = std::f64::consts::LN_10;
        let defs = Module::Eq.all_defs();
        let v = |i: usize| defs[i].to_plain(host[i]);
        let control = self.fs / CONTROL_STEP as f64;
        for (b, band) in self.bands.iter_mut().enumerate() {
            let (attack, release) = (v(ATTACK + b * PER_BAND_TIMES) / T90, v(RELEASE + b * PER_BAND_TIMES) / T90);
            band.attack = pole(attack, control) as f64;
            band.release = pole(release, control) as f64;
            // The detector lets go before the band does, or it would hold a quick release up.
            band.fall = pole(25.0f64.min(release * 0.28), self.fs) as f64;
            let v = |i: usize| v(b * PER_BAND + i);
            band.on = v(ON) as f32;
            band.wanted = (v(SHAPE) as usize, v(PLACE) as usize);
            band.target = [v(FREQ).ln(), v(GAIN), v(Q).ln()];
            (band.dynamic, band.threshold) = (v(DYNAMIC), v(THRESHOLD));
            if !band.active() {
                band.clear(); // nothing to hear, so nothing to glide
            }
        }
        self.output.target = lin(v(OUTPUT) as f32);
        self.bypass.target = v(BYPASS) as f32;
    }
    /// What a sound gains that is left alone.
    pub fn gain(&self) -> f32 {
        self.output.now
    }
    /// How far the dynamics have moved each band, in dB.
    pub fn moved(&self, band: usize) -> f32 {
        self.bands[band].moved as f32
    }
    pub fn tick(&mut self, x: [f32; 2]) -> ([f32; 2], Telemetry) {
        if self.step == 0 {
            self.step = CONTROL_STEP;
            for b in self.bands.iter_mut().filter(|b| b.active()) {
                b.control(self.fs, self.control_glide, b.attack, b.release);
            }
        }
        self.step -= 1;
        let mut y = x.map(f64::from);
        let mut t = Telemetry { input: x[0].abs().max(x[1].abs()), ..Default::default() };
        for b in self.bands.iter_mut().filter(|b| b.active()) {
            y = b.run(y, b.fall, self.glide, self.step + 1);
            if b.moved.abs() > t.gain_db.abs() as f64 {
                t.gain_db = b.moved as f32;
            }
        }
        let (gain, b) = (self.output.next(self.glide), self.bypass.next(self.glide));
        let out = if b == 1.0 { x } else { std::array::from_fn(|c| {
            let y = y[c] as f32 * gain;
            y + (x[c] - y) * b
        }) };
        t.output = out[0].abs().max(out[1].abs());
        (out, t)
    }
}

