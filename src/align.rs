//! Phase aligner: delays, flips and rotates a track so that it adds up best with a reference
//! on the sidechain. "Learn" captures a few seconds of both and sets the controls.

use crate::dsp::lin;
use crate::params::{choice, d, Curve, Def, Unit, Values, ONOFF};
use crate::shared::{Edit, Shared};
use std::cell::UnsafeCell;
use std::f64::consts::{PI, TAU};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::*};
use std::sync::Arc;

pub const DELAY: usize = 0;
pub const POLARITY: usize = 1;
pub const ROTATE: usize = 2;
pub const LEARN: usize = 3;
pub const HEAR_SUM: usize = 4;
pub const BYPASS: usize = 5;

pub static DEFS: [Def; 6] = [
    d("Delay", "Align", -MAX_DELAY_MS, MAX_DELAY_MS, 0.0, Curve::Linear, Unit::SignedMs),
    choice("Polarity", "Align", &["Normal", "Flipped"], 0.0),
    // Corner of a first-order all-pass: the lower it is, the more of the spectrum is turned.
    d("Rotate Above", "Align", 20.0, 20000.0, 20000.0, Curve::Log, Unit::LpHz),
    choice("Learn", "Align", ONOFF, 0.0),
    choice("Hear Sum", "Monitor", ONOFF, 0.0),
    choice("Bypass", "Monitor", ONOFF, 0.0),
];

pub const MAX_DELAY_MS: f64 = 10.0;
const HALF_TAPS: usize = 16;
const LEARN_SECONDS: f64 = 4.0;
const MIN_LEARN_SECONDS: f64 = 0.5;

/// The track can be advanced as well as delayed, so the plugin always sits at mid-range.
pub fn latency(sample_rate: f64) -> usize {
    (MAX_DELAY_MS * 0.001 * sample_rate).ceil() as usize + HALF_TAPS
}

// ---------------------------------------------------------------- analysis

#[derive(Clone, Copy, Debug)]
pub struct Match {
    pub delay_ms: f64,
    pub flip: bool,
    pub rotate_hz: Option<f64>,
    /// Correlation with the reference, -1..1.
    pub before: f64,
    pub after: f64,
}

fn dot(a: &[f32], b: &[f32]) -> f64 {
    let mut total = 0.0;
    for (a, b) in a.chunks(4096).zip(b.chunks(4096)) {
        let mut lanes = [0f32; 16];
        let (ca, cb) = (a.chunks_exact(16), b.chunks_exact(16));
        let tail: f32 = ca.remainder().iter().zip(cb.remainder()).map(|(x, y)| x * y).sum();
        for (x, y) in ca.zip(cb) {
            for i in 0..16 {
                lanes[i] += x[i] * y[i];
            }
        }
        total += (lanes.iter().sum::<f32>() + tail) as f64;
    }
    total
}

/// Find the settings that make `[track, reference]` frames add up best.
pub fn analyse(frames: &[[f32; 2]], sample_rate: f64) -> Option<Match> {
    // Alignment is decided well below 20 kHz; averaging high rates down keeps this quick.
    let step = ((sample_rate / 50000.0).ceil() as usize).max(1);
    let sr = sample_rate / step as f64;
    let pick = |c: usize| -> Vec<f32> {
        frames.chunks_exact(step).map(|k| k.iter().map(|f| f[c]).sum::<f32>() / step as f32).collect()
    };
    let (x, y) = (pick(0), pick(1));
    let reach = (MAX_DELAY_MS * 0.001 * sr).floor() as i64;
    let tail = (0.015 * sr) as i64;
    if (x.len() as i64) < 4 * (reach + tail) {
        return None;
    }
    let norm = (dot(&x, &x) * dot(&y, &y)).sqrt();
    if norm < 1e-9 {
        return None;
    }
    // r[lag]: correlation once the track is delayed by `lag` samples.
    let r: Vec<f64> = (-reach..=reach + tail)
        .map(|lag| {
            let s = lag.unsigned_abs() as usize;
            (if lag >= 0 { dot(&x[..x.len() - s], &y[s..]) } else { dot(&x[s..], &y[..y.len() - s]) }) / norm
        })
        .collect();

    // Filtering the track with an all-pass keeps its energy and just filters r, backwards.
    let rotated = |hz: Option<f64>| -> Vec<f64> {
        let mut out = r.clone();
        if let Some(hz) = hz {
            let c = allpass_coef(hz, sr);
            let (mut x1, mut y1) = (0.0, 0.0);
            for v in out.iter_mut().rev() {
                let y = c * *v + x1 - c * y1;
                (x1, y1) = (*v, y);
                *v = y;
            }
        }
        out.truncate(2 * reach as usize + 1);
        out
    };
    // Low drums correlate almost equally well a cycle away, so prefer the nearer match.
    let best = |r: &[f64]| {
        let score = |i: usize| r[i].abs() * (1.0 - 0.05 * (i as i64 - reach).abs() as f64 / reach as f64);
        let i = (0..r.len()).max_by(|&a, &b| score(a).total_cmp(&score(b))).unwrap_or(reach as usize);
        (score(i), i)
    };
    let mut pick = (rotated(None), None);
    let mut top = best(&pick.0);
    let plain = top.0;
    for k in 0..48 {
        let hz = 40.0 * (8000.0f64 / 40.0).powf(k as f64 / 47.0);
        let candidate = rotated(Some(hz));
        let b = best(&candidate);
        // Rotation smears transients a little: only use it when it clearly helps.
        if b.0 > top.0 && b.0 > plain * 1.03 {
            top = b;
            pick = (candidate, Some(hz));
        }
    }
    let (r, i) = (&pick.0, top.1);
    let sign = r[i].signum();
    let mut offset = 0.0;
    if i > 0 && i + 1 < r.len() {
        let (a, b, c) = (r[i - 1] * sign, r[i] * sign, r[i + 1] * sign);
        let bend = a - 2.0 * b + c;
        if bend < 0.0 {
            offset = (0.5 * (a - c) / bend).clamp(-0.5, 0.5);
        }
    }
    Some(Match {
        delay_ms: ((i as i64 - reach) as f64 + offset) / sr * 1000.0,
        flip: sign < 0.0,
        rotate_hz: pick.1,
        before: rotated(None)[reach as usize],
        after: r[i] * sign,
    })
}

fn allpass_coef(hz: f64, sr: f64) -> f64 {
    let t = (PI * hz.min(sr * 0.49) / sr).tan();
    (t - 1.0) / (t + 1.0)
}

// ---------------------------------------------------------------- capture

const IDLE: u32 = 0;
const CAPTURING: u32 = 1;
const READY: u32 = 2;

/// Hand-over buffer. The audio thread owns it unless `state` is READY; then the main thread does.
pub struct Capture {
    state: AtomicU32,
    len: AtomicUsize,
    frames: UnsafeCell<Vec<[f32; 2]>>,
    sample_rate: f64,
}
unsafe impl Sync for Capture {}

impl Capture {
    fn new(sample_rate: f64) -> Self {
        Self {
            state: AtomicU32::new(IDLE),
            len: AtomicUsize::new(0),
            frames: UnsafeCell::new(vec![[0.0; 2]; (LEARN_SECONDS * sample_rate) as usize]),
            sample_rate,
        }
    }
    pub fn ready(&self) -> bool {
        self.state.load(Acquire) == READY
    }
    /// Main thread: analyse a finished capture and set the controls. Returns true if it did.
    pub fn finish(&self, shared: &Shared) -> bool {
        if !self.ready() {
            return false;
        }
        // SAFETY: READY means the audio thread has let go of the buffer.
        let frames = unsafe { &(&*self.frames.get())[..self.len.load(Relaxed)] };
        let found = analyse(frames, self.sample_rate).filter(|m| m.after > 0.15);
        let set = |i: usize, host: f64| {
            shared.edits.push(Edit::Begin(i as u32));
            shared.set(i, host);
            shared.edits.push(Edit::Value(i as u32, shared.get(i)));
            shared.edits.push(Edit::End(i as u32));
        };
        if let Some(m) = found {
            set(DELAY, DEFS[DELAY].to_host(m.delay_ms));
            set(POLARITY, m.flip as u8 as f64);
            set(ROTATE, DEFS[ROTATE].to_host(m.rotate_hz.unwrap_or(DEFS[ROTATE].max)));
        }
        set(LEARN, 0.0);
        shared.outcome.store(if found.is_some() { FOUND } else { NO_MATCH }, Relaxed);
        self.state.store(IDLE, Release);
        true
    }
}

pub const NOTHING_YET: u32 = 0;
pub const FOUND: u32 = 1;
pub const NO_MATCH: u32 = 2;

// ---------------------------------------------------------------- audio

/// Everything that is delayed together.
#[derive(Clone, Copy, Default)]
struct Slot {
    raw: [f32; 2],
    turned: [f32; 2],
    reference: [f32; 2],
}

#[derive(Clone, Copy, Default)]
struct Correlator {
    xy: f64,
    xx: f64,
    yy: f64,
}
impl Correlator {
    fn add(&mut self, x: f32, y: f32, c: f64) {
        let (x, y) = (x as f64, y as f64);
        self.xy += (x * y - self.xy) * c;
        self.xx += (x * x - self.xx) * c;
        self.yy += (y * y - self.yy) * c;
    }
    fn value(&self) -> f32 {
        let n = (self.xx * self.yy).sqrt();
        if n < 1e-9 { f32::NAN } else { (self.xy / n) as f32 }
    }
}

pub struct Aligner {
    shared: Arc<Shared>,
    pub capture: Arc<Capture>,
    sr: f64,
    latency: usize,
    line: Vec<Slot>,
    pos: usize,
    // targets
    delay: f64,
    polarity: f32,
    turn: f32,
    coef: f32,
    learn: bool,
    hear: f32,
    bypass: f32,
    // glides
    glide: f32,
    now_delay: f64,
    now: [f32; 4],
    allpass: [[f32; 2]; 2],
    taps: [f32; 2 * HALF_TAPS],
    taps_for: f64,
    before: Correlator,
    after: Correlator,
    envelope: [f32; 2],
    count: u32,
}

impl Aligner {
    pub fn new(sr: f64, shared: Arc<Shared>, values: &Values) -> Self {
        let latency = latency(sr);
        let mut a = Self {
            shared,
            capture: Arc::new(Capture::new(sr)),
            sr,
            latency,
            line: vec![Slot::default(); 2 * latency + 2 * HALF_TAPS],
            pos: 0,
            delay: 0.0,
            polarity: 1.0,
            turn: 0.0,
            coef: 0.0,
            learn: false,
            hear: 0.0,
            bypass: 0.0,
            glide: (1.0 - (-1.0 / (0.012 * sr)).exp()) as f32,
            now_delay: 0.0,
            now: [0.0; 4],
            allpass: [[0.0; 2]; 2],
            taps: [0.0; 2 * HALF_TAPS],
            taps_for: f64::NAN,
            before: Correlator::default(),
            after: Correlator::default(),
            envelope: [0.0; 2],
            count: 0,
        };
        a.set_params(values);
        a.reset();
        a
    }

    pub fn reset(&mut self) {
        self.line.fill(Slot::default());
        self.allpass = [[0.0; 2]; 2];
        self.now_delay = self.delay;
        self.now = [self.polarity, self.turn, self.hear, self.bypass];
        self.before = Correlator::default();
        self.after = Correlator::default();
    }

    pub fn set_params(&mut self, v: &Values) {
        let plain = |i: usize| DEFS[i].to_plain(v[i]);
        self.delay = plain(DELAY) * 0.001 * self.sr;
        if self.delay.abs() < 1e-6 {
            self.delay = 0.0;
        }
        self.polarity = if plain(POLARITY) > 0.5 { -1.0 } else { 1.0 };
        let hz = plain(ROTATE);
        self.turn = if hz < DEFS[ROTATE].max * 0.999 { 1.0 } else { 0.0 };
        self.coef = allpass_coef(hz, self.sr) as f32;
        self.hear = plain(HEAR_SUM) as f32;
        self.bypass = plain(BYPASS) as f32;
        let learn = plain(LEARN) > 0.5;
        let state = &self.capture.state;
        if learn && !self.learn && state.load(Acquire) == IDLE {
            self.capture.len.store(0, Relaxed);
            self.shared.outcome.store(NOTHING_YET, Relaxed);
            state.store(CAPTURING, Release);
        } else if !learn && state.load(Acquire) == CAPTURING {
            // Stopped by hand: use what there is, if it is enough.
            let enough = self.capture.len.load(Relaxed) as f64 > MIN_LEARN_SECONDS * self.sr;
            state.store(if enough { READY } else { IDLE }, Release);
        }
        self.learn = learn;
    }

    fn capture(&mut self, track: f32, reference: f32) {
        for (e, x) in self.envelope.iter_mut().zip([track, reference]) {
            *e = x.abs().max(*e * (1.0 - 1.0 / (0.05 * self.sr as f32)));
        }
        if self.capture.state.load(Relaxed) != CAPTURING {
            return;
        }
        // Skip gaps, so sparse parts still fill the buffer with something useful.
        if self.envelope[0].min(self.envelope[1]) > 0.003 {
            // SAFETY: CAPTURING means the buffer is ours.
            let frames = unsafe { &mut *self.capture.frames.get() };
            let n = self.capture.len.load(Relaxed);
            if n < frames.len() {
                frames[n] = [track, reference];
                self.capture.len.store(n + 1, Relaxed);
            } else {
                self.capture.state.store(READY, Release);
            }
        }
    }

    pub fn tick(&mut self, input: [f32; 2], reference: [f32; 2]) -> [f32; 2] {
        let clean = |x: [f32; 2]| x.map(|s| if s.is_finite() { s } else { 0.0 });
        let (raw, reference) = (clean(input), clean(reference));
        let mono = |x: [f32; 2]| (x[0] + x[1]) * 0.5;
        self.capture(mono(raw), mono(reference));

        for (now, to) in self.now.iter_mut().zip([self.polarity, self.turn, self.hear, self.bypass]) {
            *now = if (to - *now).abs() < 1e-4 { to } else { *now + (to - *now) * self.glide };
        }
        let gap = self.delay - self.now_delay;
        self.now_delay = if gap.abs() < 1e-3 { self.delay } else { self.now_delay + gap * self.glide as f64 };
        let [polarity, turn, hear, bypass] = self.now;

        let mut turned = raw;
        for c in 0..2 {
            let [x1, y1] = self.allpass[c];
            let mut y = self.coef * raw[c] + x1 - self.coef * y1;
            if y.abs() < 1e-20 {
                y = 0.0;
            }
            self.allpass[c] = [raw[c], y];
            if turn > 0.0 {
                turned[c] += (y - raw[c]) * turn;
            }
        }
        let n = self.line.len();
        self.line[self.pos] = Slot { raw, turned, reference };
        let at = |line: &[Slot], pos: usize, back: usize| line[(pos + n - back) % n];
        let centre = at(&self.line, self.pos, self.latency);

        let total = self.latency as f64 + self.now_delay;
        let whole = total.floor();
        let fraction = total - whole;
        let whole = whole as usize;
        let mut y = [0.0; 2];
        if fraction == 0.0 {
            y = at(&self.line, self.pos, whole).turned;
        } else {
            if fraction != self.taps_for {
                self.taps_for = fraction;
                let mut sum = 0.0;
                for (k, t) in self.taps.iter_mut().enumerate() {
                    let u = k as f64 - (HALF_TAPS as f64 - 1.0) - fraction;
                    let window = 0.42 + 0.5 * (PI * u / HALF_TAPS as f64).cos() + 0.08 * (TAU * u / HALF_TAPS as f64).cos();
                    *t = (if u.abs() < 1e-9 { 1.0 } else { (PI * u).sin() / (PI * u) } * window) as f32;
                    sum += *t;
                }
                self.taps.iter_mut().for_each(|t| *t /= sum);
            }
            for (k, t) in self.taps.iter().enumerate() {
                let s = at(&self.line, self.pos, whole + k + 1 - HALF_TAPS).turned;
                y[0] += s[0] * t;
                y[1] += s[1] * t;
            }
        }
        self.pos = (self.pos + 1) % n;

        let y = y.map(|s| s * polarity);
        let c = 1.0 / (0.4 * self.sr);
        self.before.add(mono(centre.raw), mono(centre.reference), c);
        self.after.add(mono(y), mono(centre.reference), c);
        self.count += 1;
        if self.count % 2 == 0 {
            self.shared.scope.push([mono(y), mono(centre.reference)]);
        }
        if self.count >= (self.sr / 60.0) as u32 {
            self.count = 0;
            self.shared.correlation[0].store(self.before.value().to_bits(), Relaxed);
            self.shared.correlation[1].store(self.after.value().to_bits(), Relaxed);
            let capturing = self.capture.state.load(Relaxed) == CAPTURING;
            let filled = self.capture.len.load(Relaxed) as f64 / (LEARN_SECONDS * self.sr);
            self.shared.progress.store(if capturing { (filled * 100.0) as u32 } else { 0 }, Relaxed);
        }

        let mut out = [0.0; 2];
        for c in 0..2 {
            let own = if bypass == 1.0 { centre.raw[c] } else { y[c] + (centre.raw[c] - y[c]) * bypass };
            // Halved, so listening to the sum is no louder than the parts.
            out[c] = if hear == 0.0 { own } else { own + ((own + centre.reference[c]) * lin(-6.0206) - own) * hear };
        }
        out
    }
}
