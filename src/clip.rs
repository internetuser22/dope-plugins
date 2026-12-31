//! Clipper with a true-peak ceiling and meter.
//!
//! Clipping happens at up to four times the sample rate. Going back down rounds the corners off, which
//! lets the wave swing past the ceiling again between samples; a lookahead gain takes that back.

use crate::dsp::{db, lin, pole, Delay, Resampler, Smooth, Telemetry};
use crate::limiter::{oversampling, Ceiling, TruePeak};
use crate::params::{choice, d, structural, Curve, Def, Unit, Values, ONOFF};

pub const DRIVE: usize = 0;
pub const CEILING: usize = 1;
pub const KNEE: usize = 2;
pub const MIX: usize = 3;
pub const TRUE_PEAK: usize = 4;
pub const BYPASS: usize = 5;

pub static DEFS: [Def; 6] = [
    d("Drive", "Clip", -24.0, 24.0, 0.0, Curve::Linear, Unit::SignedDb),
    d("Ceiling", "Clip", -24.0, 0.0, -1.0, Curve::Linear, Unit::Db),
    d("Knee", "Clip", 0.0, 18.0, 3.0, Curve::Linear, Unit::Db),
    d("Mix", "Output", 0.0, 100.0, 100.0, Curve::Linear, Unit::Percent),
    structural(choice("True Peak", "Output", ONOFF, 1.0)),
    choice("Bypass", "Output", ONOFF, 0.0),
];

pub fn latency(fs: f64, true_peak: bool) -> usize {
    Resampler::latency(oversampling(fs)) + if true_peak { Ceiling::latency(fs) } else { 0 }
}

/// Where the bend starts, as a part of the ceiling: this many dB below it.
fn start(knee: f32) -> f32 {
    if knee > 0.0 { lin(-knee) } else { 1.0 }
}
/// Straight up to `start`, then bending towards the limit without ever passing it.
fn shape(x: f32, limit: f32, start: f32) -> f32 {
    let (a, start) = (x.abs(), start * limit);
    if a <= start {
        return x;
    }
    let room = limit - start;
    let y = if room < 1e-4 * limit { limit } else { start + room * ((a - start) / room).tanh() };
    y.copysign(x)
}
/// What clipping takes from a peak of this level, in dB.
pub fn gain_db(level: f32, ceiling: f32, knee: f32) -> f32 {
    let x = lin(level);
    db(shape(x, lin(ceiling), start(knee))) - db(x)
}

pub struct Clip {
    os: usize,
    drive: Smooth,
    limit: Smooth,
    start: Smooth,
    mix: Smooth,
    bypass: Smooth,
    glide: f32,
    resampler: Resampler,
    /// The input, driven and not, in step with what comes back from the clipper
    driven: Delay,
    dry: Delay,
    inner: usize,
    ceiling: Option<Ceiling>,
    untouched: Delay,
    latency: usize,
    trimmed: f32,
    trim_fall: f32,
    pub meter: TruePeak,
}

impl Clip {
    pub fn new(fs: f64, host: &Values) -> Self {
        let (os, on) = (oversampling(fs), host[TRUE_PEAK] > 0.5);
        let (inner, latency) = (latency(fs, false), latency(fs, on));
        let mut c = Self {
            os,
            drive: Smooth::at(1.0),
            limit: Smooth::at(1.0),
            start: Smooth::at(1.0),
            mix: Smooth::at(1.0),
            bypass: Smooth::at(0.0),
            glide: pole(8.0, fs),
            resampler: Resampler::new(os),
            driven: Delay::new(inner),
            dry: Delay::new(inner),
            inner,
            ceiling: on.then(|| Ceiling::new(fs)),
            untouched: Delay::new(latency),
            latency,
            trimmed: 0.0,
            trim_fall: pole(500.0, fs),
            meter: TruePeak::new(fs),
        };
        c.set_params(host);
        c.reset();
        c
    }
    pub fn latency(&self) -> usize {
        self.latency
    }
    /// What a sound gains that is left alone.
    pub fn gain(&self) -> f32 {
        1.0 + (self.drive.now - 1.0) * self.mix.now
    }
    /// What the true-peak ceiling has lately taken off, in dB.
    pub fn trimmed(&self) -> f32 {
        self.trimmed
    }
    fn glides(&mut self) -> [&mut Smooth; 5] {
        [&mut self.drive, &mut self.limit, &mut self.start, &mut self.mix, &mut self.bypass]
    }
    pub fn reset(&mut self) {
        self.resampler = Resampler::new(self.os);
        [&mut self.driven, &mut self.dry, &mut self.untouched].into_iter().for_each(Delay::clear);
        if let Some(c) = &mut self.ceiling {
            c.reset();
        }
        self.meter.reset();
        self.trimmed = 0.0;
        self.glides().into_iter().for_each(|s| s.now = s.target);
    }
    pub fn set_params(&mut self, host: &Values) {
        let v = |i: usize| DEFS[i].to_plain(host[i]) as f32;
        self.drive.target = lin(v(DRIVE));
        self.limit.target = lin(v(CEILING));
        self.start.target = start(v(KNEE));
        self.mix.target = v(MIX) * 0.01;
        self.bypass.target = v(BYPASS);
        if let Some(c) = &mut self.ceiling {
            c.set_limit(v(CEILING));
        }
    }
    pub fn tick(&mut self, x: [f32; 2]) -> ([f32; 2], Telemetry) {
        let glide = self.glide;
        self.glides().into_iter().for_each(|s| {
            s.next(glide);
        });
        let mut t = Telemetry::default();
        let w = x.map(|s| s * self.drive.now);
        // Only what clipping changes is resampled, so that sound below the bend passes untouched.
        let mut up = self.resampler.up(w);
        for sub in &mut up[..self.os] {
            for s in sub {
                let y = shape(*s, self.limit.now, self.start.now);
                if y != *s {
                    t.gain_db = t.gain_db.min(db(y.abs()) - db(s.abs()));
                }
                *s = y - *s;
            }
        }
        let change = self.resampler.down(up);
        let (played, dry) = (self.driven.run(w, self.inner), self.dry.run(x, self.inner));
        t.input = played[0].abs().max(played[1].abs());
        t.key = t.input;
        let mut out: [f32; 2] = std::array::from_fn(|c| dry[c] + (played[c] + change[c] - dry[c]) * self.mix.now);
        if let Some(c) = &mut self.ceiling {
            let (y, gain) = c.tick(out);
            out = y;
            self.trimmed -= self.trimmed * self.trim_fall;
            self.trimmed = if gain < 1.0 { self.trimmed.min(db(gain)) } else if self.trimmed > -0.01 { 0.0 } else { self.trimmed };
        }
        let plain = self.untouched.run(x, self.latency);
        let b = self.bypass.now;
        if b == 1.0 {
            out = plain;
            t.gain_db = 0.0;
            self.trimmed = 0.0;
            t.input = plain[0].abs().max(plain[1].abs());
            t.key = t.input;
        } else if b > 0.0 {
            (0..2).for_each(|c| out[c] += (plain[c] - out[c]) * b);
        }
        self.meter.push(out);
        t.output = out[0].abs().max(out[1].abs());
        (out, t)
    }
}
