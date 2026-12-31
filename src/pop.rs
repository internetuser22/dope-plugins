//! Plosive filter: ducks the lows for as long as a "p" or "b" blows into the microphone.
//!
//! A pop is air, not voice: a burst below the voice's own lowest note, with little above it. So the
//! detector listens underneath the voice, and wants that to stick out twice: against the voice at
//! the same moment, and against how much lies down there usually. Boomy or deep voices do neither.
//!
//! It has to hear a pop some time before it ducks it. Next to Smooth in the chain, which has to wait
//! anyway, it listens to what goes into Smooth and ducks what comes out, at no extra delay.

use crate::dsp::{db, lin, pole, Delay, Smooth, Svf, SvfCoef, Telemetry, BUTTER4_Q};
use crate::eq::{sections, Section};
use crate::limiter::Glide;
use crate::params::{choice, d, structural, Curve, Def, Unit, Values, ONOFF};

pub const SENSITIVITY: usize = 0;
pub const FREQUENCY: usize = 1;
pub const MAX_CUT: usize = 2;
pub const RELEASE: usize = 3;
pub const MIX: usize = 4;
pub const OUTPUT: usize = 5;
pub const REALTIME: usize = 6;
pub const BYPASS: usize = 7;

pub static DEFS: [Def; 8] = [
    d("Sensitivity", "Pop", 0.0, 100.0, 50.0, Curve::Linear, Unit::Percent),
    d("Frequency", "Pop", 50.0, 400.0, 150.0, Curve::Log, Unit::Hz),
    d("Max Cut", "Pop", 0.0, 36.0, 24.0, Curve::Linear, Unit::Db),
    d("Release", "Pop", 10.0, 500.0, 60.0, Curve::Log, Unit::Ms),
    d("Mix", "Output", 0.0, 100.0, 100.0, Curve::Linear, Unit::Percent),
    d("Output", "Output", -24.0, 24.0, 0.0, Curve::Linear, Unit::SignedDb),
    structural(choice("Realtime", "Pop", ONOFF, 0.0)),
    choice("Bypass", "Output", ONOFF, 0.0),
];

/// Where the detector stops listening for air. Voices hardly reach below it.
const AIR: f64 = 80.0;
/// Where it starts listening for voice.
const VOICE: f64 = 300.0;
/// Nothing this quiet is a pop.
const FLOOR: f32 = -50.0;
/// How long the detector takes to be sure, and how long the cut then takes to come in.
const NOTICE: f64 = 0.010;
const EASE: f64 = 0.010;
const LONGEST: f64 = 0.25;

pub fn latency(fs: f64, realtime: bool) -> usize {
    if realtime { 0 } else { ((NOTICE + EASE) * fs).round() as usize }
}

/// The filter at a given cut: two shelves, which together fall by 24 dB per octave.
pub fn shelf(frequency: f64, cut: f64, fs: f64) -> [Section; 2] {
    let (s, _) = sections(1, frequency, cut * 0.5, 1.0, fs);
    [s[0]; 2]
}

#[derive(Clone, Copy, Default)]
struct Ear {
    air: [Svf; 2],
    voice: [Svf; 2],
    /// The lows as they go in and out, for the display only
    shown: [[Svf; 2]; 2],
}

fn follow(now: &mut f32, to: f32, rise: f32, fall: f32) {
    *now += (to - *now) * if to > *now { rise } else { fall };
    if *now < 1e-12 {
        *now = 0.0;
    }
}

const STEP: u32 = 16;

pub struct Pop {
    fs: f64,
    air_c: [SvfCoef; 2],
    voice_c: [SvfCoef; 2],
    shown_c: [SvfCoef; 2],
    ears: [Ear; 2],
    /// Power of the air, of the voice, and of what usually lies where the air is
    air: f32,
    voice: f32,
    usual: f32,
    shown: [f32; 2],
    quick: [f32; 2],
    usual_c: [f32; 2],
    margins: [f32; 2],
    max_cut: f32,
    frequency: f64,
    recovery: f32,
    glide: Glide,
    cut: f32,
    excess: f32,
    /// The same, falling slowly enough to be seen
    seen: f32,
    lasting: u32,
    longest: u32,
    /// Shared delay: holds the cut back by what Smooth waits longer than this would
    early: Option<(Delay, usize)>,
    coming: f32,
    now: [Section; 2],
    goal: [Section; 2],
    left: u32,
    state: [[[f64; 2]; 2]; 2],
    mix: Smooth,
    output: Smooth,
    bypass: Smooth,
    smoothing: f32,
    delay: Delay,
    latency: usize,
}

impl Pop {
    pub fn new(fs: f64, host: &Values) -> Self {
        Self::build(fs, host, None)
    }
    /// For use around something that delays by `wait`, at least as long as `latency`: `listen` to what
    /// goes in, then `duck` what comes out.
    pub fn around(fs: f64, host: &Values, wait: usize) -> Self {
        Self::build(fs, host, Some(wait - latency(fs, false)))
    }
    fn build(fs: f64, host: &Values, spare: Option<usize>) -> Self {
        let realtime = host[REALTIME] > 0.5;
        let latency = if spare.is_some() { 0 } else { latency(fs, realtime) };
        let filter = |f: f64| BUTTER4_Q.map(|q| SvfCoef::new(f, q, fs));
        // Realtime cannot see a pop coming, so it has to be quick about it.
        let ease = if realtime { 0.002 } else { EASE };
        let flat = shelf(100.0, 0.0, fs);
        let mut p = Self {
            fs,
            air_c: filter(AIR),
            voice_c: filter(VOICE),
            shown_c: filter(150.0),
            ears: Default::default(),
            air: 0.0,
            voice: 0.0,
            usual: 0.0,
            shown: [0.0; 2],
            quick: [pole(3.0, fs), pole(15.0, fs)],
            usual_c: [pole(400.0, fs), pole(800.0, fs)],
            margins: [0.0; 2],
            max_cut: 0.0,
            frequency: 0.0,
            recovery: 1.0,
            glide: Glide::new((ease * 0.5 * fs) as usize, (0.015 * fs) as usize),
            cut: 0.0,
            excess: 0.0,
            seen: 0.0,
            lasting: 0,
            longest: (LONGEST * fs) as u32,
            early: spare.map(|n| (Delay::new(n), n)),
            coming: 0.0,
            now: flat,
            goal: flat,
            left: 0,
            state: Default::default(),
            mix: Smooth::at(1.0),
            output: Smooth::at(1.0),
            bypass: Smooth::at(0.0),
            smoothing: pole(8.0, fs),
            delay: Delay::new(latency),
            latency,
        };
        p.set_params(host);
        p.reset();
        p
    }
    pub fn latency(&self) -> usize {
        self.latency
    }
    pub fn gain(&self) -> f32 {
        self.output.now
    }
    /// How far the air sticks out, in dB (above zero it is taken for a pop), and the cut.
    pub fn state(&self) -> [f32; 2] {
        [self.seen, self.cut]
    }
    pub fn reset(&mut self) {
        self.ears = Default::default();
        (self.air, self.voice, self.usual, self.shown) = (0.0, 0.0, 0.0, [0.0; 2]);
        self.glide.reset();
        (self.cut, self.coming, self.excess, self.seen, self.left, self.lasting) = (0.0, 0.0, -60.0, -60.0, 0, 0);
        if let Some((d, _)) = &mut self.early {
            d.clear();
        }
        self.now = shelf(self.frequency, 0.0, self.fs);
        self.goal = self.now;
        self.state = Default::default();
        self.delay.clear();
        for s in [&mut self.mix, &mut self.output, &mut self.bypass] {
            s.now = s.target;
        }
    }
    pub fn set_params(&mut self, host: &Values) {
        let v = |i: usize| DEFS[i].to_plain(host[i]);
        let sense = v(SENSITIVITY) as f32 * 0.01;
        self.margins = [12.0 - 20.0 * sense, 12.8 - 16.0 * sense];
        self.max_cut = v(MAX_CUT) as f32;
        let f = v(FREQUENCY);
        if f != self.frequency {
            self.frequency = f;
            self.shown_c = BUTTER4_Q.map(|q| SvfCoef::new(f, q, self.fs));
        }
        self.recovery = pole(v(RELEASE) / std::f64::consts::LN_10, self.fs);
        self.mix.target = (v(MIX) * 0.01) as f32;
        self.output.target = lin(v(OUTPUT) as f32);
        self.bypass.target = v(BYPASS) as f32;
    }

    /// The cut this moment calls for, in dB.
    fn judge(&mut self, x: [f32; 2]) -> f32 {
        let (mut air, mut voice) = (0f32, 0f32);
        for (ear, x) in self.ears.iter_mut().zip(x) {
            let mut low = x as f64;
            let mut side = 0.0;
            for (s, c) in ear.air.iter_mut().zip(&self.air_c) {
                let (l, h) = s.run(c, low);
                // Band and low are a quarter cycle apart, so together they show the level at once.
                side = c.band(low, l, h);
                low = l;
            }
            let mut high = x as f64;
            for (s, c) in ear.voice.iter_mut().zip(&self.voice_c) {
                high = s.run(c, high).1;
            }
            air += (low * low + side * side) as f32;
            voice += (high * high) as f32 * 2.0;
        }
        let [rise, fall] = self.quick;
        follow(&mut self.air, air, rise, fall);
        follow(&mut self.voice, voice, rise, fall);
        let power = |p: f32| db(p.max(1e-12)) * 0.5;
        let level = power(self.air);
        let bar = (power(self.voice) + self.margins[0]).max(power(self.usual) + self.margins[1]).max(FLOOR);
        self.excess = level - bar;
        self.seen = self.excess.max(self.seen - (40.0 / self.fs) as f32);
        // Pops must not pass for what is usual, or the next one would go unnoticed.
        // What lasts is not a pop, though, but a bass note or rumble.
        self.lasting = if self.excess > 0.0 { self.lasting.saturating_add(1) } else { 0 };
        let pop = (1..self.longest).contains(&self.lasting);
        let rise = self.usual_c[0] * if pop { 0.05 } else { 1.0 };
        follow(&mut self.usual, air, rise, self.usual_c[1]);
        -(self.excess * 2.0).clamp(0.0, self.max_cut)
    }

    pub fn listen(&mut self, x: [f32; 2]) {
        let want = self.judge(x);
        self.coming = self.glide.run(want, self.recovery, None);
        if let Some((d, n)) = &mut self.early {
            self.coming = d.run([self.coming; 2], *n)[0];
        }
    }
    pub fn tick(&mut self, x: [f32; 2]) -> ([f32; 2], Telemetry) {
        self.listen(x);
        let dry = self.delay.run(x, self.latency);
        self.duck(dry)
    }
    pub fn duck(&mut self, dry: [f32; 2]) -> ([f32; 2], Telemetry) {
        for s in [&mut self.mix, &mut self.output, &mut self.bypass] {
            s.next(self.smoothing);
        }
        self.cut = self.coming;
        if self.left == 0 {
            self.now = self.goal;
            self.goal = shelf(self.frequency, self.cut as f64, self.fs);
            self.left = STEP;
        }
        let part = 1.0 / self.left as f64;
        for (now, goal) in self.now.iter_mut().zip(&self.goal) {
            now.approach(goal, part);
        }
        self.left -= 1;

        let mut wet = [0f32; 2];
        let mut shown = [0f32; 2];
        for c in 0..2 {
            let mut y = dry[c] as f64;
            for (s, state) in self.now.iter().zip(&mut self.state[c]) {
                y = s.output(state, y);
            }
            wet[c] = dry[c] + (y as f32 - dry[c]) * self.mix.now;
            for (k, v) in [dry[c], wet[c]].into_iter().enumerate() {
                let mut v = v as f64;
                for (s, co) in self.ears[c].shown[k].iter_mut().zip(&self.shown_c) {
                    v = s.run(co, v).0;
                }
                shown[k] = shown[k].max((v * v) as f32 * 2.0);
            }
        }
        for (now, to) in self.shown.iter_mut().zip(shown) {
            follow(now, to, self.quick[0], self.quick[1]);
        }
        let b = self.bypass.now;
        let mut t = Telemetry {
            input: self.shown[0].sqrt(),
            output: self.shown[1].sqrt() * self.output.now,
            key: self.voice.sqrt(),
            gain_db: self.cut * self.mix.now,
        };
        if b == 1.0 {
            (t.gain_db, t.output) = (0.0, t.input);
            self.seen = -60.0;
            return (dry, t);
        }
        (std::array::from_fn(|c| {
            let y = wet[c] * self.output.now;
            y + (dry[c] - y) * b
        }), t)
    }
}
