use dope::dsp::{db, lin};
use dope::params::{defaults, Def, Values};
use dope::rack::{self, orders, Module, Rack, MODULES};
use dope::shared::Shared;
use dope::{clip, comp, eq, limiter, pop, smooth, tape};
use std::f64::consts::TAU;

const SR: f64 = 48000.0;

fn values(defs: &'static [Def], set: &[(usize, f64)]) -> Values {
    let mut v = defaults(defs);
    for &(i, plain) in set {
        v[i] = defs[i].to_host(plain);
    }
    v
}
struct Run {
    rack: Rack,
    shared: Box<Shared>,
}
impl Run {
    fn new(m: Module, fs: f64, set: &[(usize, f64)]) -> Self {
        Self { rack: Rack::single(m, fs, &values(m.all_defs(), set)), shared: Box::new(Shared::new(m.all_defs())) }
    }
    fn chain(set: &[(usize, f64)]) -> Self {
        let defs = rack::chain_defs();
        Self { rack: Rack::chain(SR, &values(defs, set)), shared: Box::new(Shared::new(defs)) }
    }
    fn tick(&mut self, x: [f32; 2], key: [f32; 2]) -> [f32; 2] {
        self.rack.tick(x, key, &self.shared)
    }
    fn mono(&mut self, x: &[f32]) -> Vec<f32> {
        x.iter().map(|&s| self.tick([s; 2], [0.0; 2])[0]).collect()
    }
}
fn sine(n: usize, hz: f64, fs: f64, level: f32) -> Vec<f32> {
    (0..n).map(|i| (i as f64 * hz / fs * TAU).sin() as f32 * lin(level)).collect()
}
/// Level in dB of the component at `hz`, over the second half.
fn tone(x: &[f32], hz: f64, fs: f64) -> f64 {
    let x = &x[x.len() / 2..];
    let (mut re, mut im, mut total) = (0.0, 0.0, 0.0);
    for (i, s) in x.iter().enumerate() {
        let w = 0.5 - 0.5 * (TAU * i as f64 / x.len() as f64).cos();
        let a = TAU * hz * i as f64 / fs;
        re += *s as f64 * a.cos() * w;
        im += *s as f64 * a.sin() * w;
        total += w;
    }
    20.0 * (2.0 * re.hypot(im) / total).max(1e-9).log10()
}
fn rms(x: &[f32]) -> f32 {
    db((x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt())
}
/// Noise that falls by 3 dB per octave, like ordinary music.
fn pink(n: usize, level: f32) -> Vec<f32> {
    let (mut seed, mut b) = (7u32, [0f32; 3]);
    let x: Vec<f32> = (0..n).map(|_| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let w = seed as f32 / u32::MAX as f32 * 2.0 - 1.0;
        b = [0.99765 * b[0] + w * 0.099046, 0.963 * b[1] + w * 0.2965164, 0.57 * b[2] + w * 1.0526913];
        b[0] + b[1] + b[2] + w * 0.1848
    }).collect();
    let g = lin(level - rms(&x));
    x.iter().map(|s| s * g).collect()
}

#[test]
fn compressor_follows_its_curve() {
    let x = sine(48000, 1000.0, SR, -8.0);
    for (ratio, want) in [(4.0, -7.5), (2.0, -5.0), (100.0, -9.9)] {
        let mut r = Run::new(Module::Comp, SR, &[(comp::RATIO, ratio), (comp::KNEE, 0.0)]);
        let got = tone(&r.mono(&x), 1000.0, SR) + 8.0;
        assert!((got - want).abs() < 0.3, "ratio {ratio}: {got}");
    }
    // Every style: silent below threshold, more reduction for more level, never beyond Range.
    for style in 0..5 {
        let set = [(comp::STYLE, style as f64), (comp::RANGE, 9.0)];
        let cut = |level: f32| {
            let mut r = Run::new(Module::Comp, SR, &set);
            tone(&r.mono(&sine(96000, 1000.0, SR, level)), 1000.0, SR) - level as f64
        };
        let (a, b, c) = (cut(-40.0), cut(-12.0), cut(0.0));
        assert!(a.abs() < 0.05 && b < -1.0 && c < b && c > -9.2, "style {style}: {a} {b} {c}");
    }
}

#[test]
fn compressor_timing_and_key() {
    // Attack is the time to cover 90 %.
    let mut r = Run::new(Module::Comp, SR, &[(comp::KNEE, 0.0), (comp::ATTACK, 20.0), (comp::RATIO, 100.0)]);
    let y = r.mono(&vec![lin(-8.0); 48000]);
    let gain = |i: usize| db(y[i]) + 8.0;
    assert!((gain(960) / gain(47999) - 0.9).abs() < 0.02, "{} of {}", gain(960), gain(47999));
    // Auto release lets go slowly after a long squeeze and quickly after a short one.
    let left = |loud: usize| {
        let mut r = Run::new(Module::Comp, SR, &[(comp::AUTO_RELEASE, 1.0), (comp::RELEASE, 50.0), (comp::ATTACK, 1.0)]);
        r.mono(&vec![1.0; loud]);
        db(*r.mono(&vec![0.01; 9600]).last().unwrap()) + 40.0
    };
    let (short, long) = (left(960), left(96000));
    assert!(short > -2.0 && long < short - 4.0, "{short} {long}");
    // An external key ducks; the internal one is then ignored.
    let mut r = Run::new(Module::Comp, SR, &[(comp::KEY_SOURCE, 1.0)]);
    let y: Vec<f32> = (0..48000).map(|i| r.tick([1.0; 2], [if i < 24000 { 0.0 } else { 1.0 }; 2])[0]).collect();
    assert_eq!(y[23999], 1.0);
    assert!(db(y[47999]) < -10.0);
}

#[test]
fn equaliser_does_what_it_draws() {
    for fs in [44100.0, 96000.0] {
        for shape in 0..6 {
            let set = [(eq::ON, 1.0), (eq::SHAPE, shape as f64), (eq::FREQ, 1000.0), (eq::GAIN, 9.0), (eq::Q, 2.0)];
            for f in [150.0, 800.0, 1100.0, 5000.0, 15000.0] {
                let mut r = Run::new(Module::Eq, fs, &set);
                let got = tone(&r.mono(&sine(fs as usize, f, fs, -20.0)), f, fs) + 20.0;
                let (sections, n) = eq::sections(shape, 1000.0, 9.0, 2.0, fs);
                let want = eq::magnitude_db(&sections[..n], f, fs);
                assert!((got - want).abs() < 0.05, "{fs} {} at {f}: {got} not {want}", eq::SHAPES[shape]);
            }
        }
    }
    // The figures themselves: a bell peaks at its gain, a shelf ends at it, a cut falls 24 dB per octave.
    let at = |shape, f| { let (s, n) = eq::sections(shape, 1000.0, 6.0, 1.0, SR); eq::magnitude_db(&s[..n], f, SR) };
    assert!((at(0, 1000.0) - 6.0).abs() < 1e-6);
    assert!((at(1, 20.0) - 6.0).abs() < 0.05 && at(1, 20000.0).abs() < 0.05);
    assert!((at(2, 20000.0) - 6.0).abs() < 0.05 && at(2, 20.0).abs() < 0.05);
    assert!((at(3, 1000.0) + 3.01).abs() < 0.05 && (at(3, 125.0) - at(3, 62.5) - 24.0).abs() < 0.3);
    assert!((at(4, 1000.0) + 3.01).abs() < 0.05);
}

#[test]
fn equaliser_sides_dynamics_and_movement() {
    let x = sine(48000, 1000.0, SR, -12.0);
    let band = |extra: &[(usize, f64)]| {
        let mut set = vec![(eq::ON, 1.0), (eq::FREQ, 1000.0)];
        set.extend(extra);
        Run::new(Module::Eq, SR, &set)
    };
    // A Side band leaves a mono signal alone.
    assert_eq!(band(&[(eq::GAIN, -12.0), (eq::PLACE, 2.0)]).mono(&x), x);
    assert!((tone(&band(&[(eq::GAIN, -12.0), (eq::PLACE, 1.0)]).mono(&x), 1000.0, SR) + 24.0).abs() < 0.05);
    // Dynamic: untouched below the threshold, moves by no more than its amount above it.
    let moved = |level: f32| {
        let mut r = band(&[(eq::DYNAMIC, -9.0), (eq::THRESHOLD, -30.0)]);
        tone(&r.mono(&sine(48000, 1000.0, SR, level)), 1000.0, SR) - level as f64
    };
    let (quiet, some, loud) = (moved(-40.0), moved(-26.0), moved(-6.0));
    assert!(quiet.abs() < 0.05 && (some + 3.0).abs() < 0.6 && (loud + 9.0).abs() < 0.3, "{quiet} {some} {loud}");
    // Jumping any control must not click: compare the roughness with that of the tone itself.
    let mut r = band(&[(eq::GAIN, 6.0)]);
    let defs = Module::Eq.defs();
    let mut y = Vec::new();
    for (step, chunk) in sine(96000, 200.0, SR, -12.0).chunks(9600).enumerate() {
        let on = (step != 7) as u8 as f64;
        let set = [
            (eq::ON, on), (eq::FREQ, if step % 2 == 0 { 100.0 } else { 9000.0 }),
            (eq::GAIN, if step % 3 == 0 { 12.0 } else { -12.0 }), (eq::SHAPE, (step % 6) as f64),
        ];
        r.rack.set_params(&values(defs, &set));
        y.extend(r.mono(chunk));
    }
    let rough = y.windows(3).map(|w| (w[0] - 2.0 * w[1] + w[2]).abs()).fold(0.0, f32::max);
    println!("largest kink {rough:.4}");
    assert!(rough < 0.02, "{rough}");
}

#[test]
fn smooth_leaves_ordinary_sound_alone() {
    // Nothing to remove: bit for bit the input, delayed.
    let x = pink(48000, -20.0);
    for (realtime, n) in [(0.0, 1024), (1.0, 0)] {
    let mode = (smooth::REALTIME, realtime);
    let mut r = Run::new(Module::Smooth, SR, &[mode, (smooth::ESS, 0.0), (smooth::HARSH, 0.0)]);
    assert_eq!(r.rack.latency(), n);
    let y = r.mono(&x);
    assert!(y[n..] == x[..x.len() - n]);
    // Defaults on pink noise: hardly anything happens.
    let y = Run::new(Module::Smooth, SR, &[mode]).mono(&x);
    let change: Vec<f32> = y[n..].iter().zip(&x).map(|(a, b)| a - b).collect();
    println!("realtime {realtime}: pink noise change {:.1} dB below", rms(&x) - rms(&change));
    assert!(rms(&change) < rms(&x) - 20.0);
    }
}

#[test]
fn smooth_catches_harsh_tones_and_hiss() {
    // A whistle at 3.2 kHz over noise comes down; the same whistle at 300 Hz is out of range.
    for (fs, realtime) in [(44100.0, 0.0), (48000.0, 0.0), (96000.0, 0.0), (44100.0, 1.0), (48000.0, 1.0), (96000.0, 1.0)] {
        let cut = |f: f64| {
            let x: Vec<f32> = pink(fs as usize, -26.0).iter().zip(sine(fs as usize, f, fs, -20.0)).map(|(a, b)| a + b).collect();
            let y = Run::new(Module::Smooth, fs, &[(smooth::REALTIME, realtime), (smooth::HARSH, 80.0), (smooth::ESS, 0.0)]).mono(&x);
            tone(&y, f, fs) - tone(&x, f, fs)
        };
        let (high, low) = (cut(3200.0), cut(300.0));
        println!("realtime {realtime}, {fs}: whistle {high:.1} dB, low tone {low:.2} dB");
        assert!(high < -5.0 && low.abs() < 0.3);
    }
    // A voice-like body with bursts of hiss: the hiss drops, the body stays.
    let body = sine(96000, 220.0, SR, -18.0);
    let hiss: Vec<f32> = {
        // An "s" lives around 5 to 9 kHz.
        let band = |b: usize, shape: f64, f: f64| {
            let at = b * eq::PER_BAND;
            [(at + eq::ON, 1.0), (at + eq::SHAPE, shape), (at + eq::FREQ, f)]
        };
        let shape = [band(0, 3.0, 5000.0), band(1, 4.0, 9000.0)].concat();
        let d = Run::new(Module::Eq, SR, &shape).mono(&pink(96000, 0.0));
        let g = lin(-16.0 - rms(&d));
        d.iter().map(|s| s * g).collect()
    };
    let ess = |i: usize| i % 24000 >= 16000;
    let x: Vec<f32> = (0..96000).map(|i| if ess(i) { hiss[i] + body[i] * 0.1 } else { body[i] }).collect();
    for (realtime, late) in [(0.0, 1024), (1.0, 0)] {
    let mode = (smooth::REALTIME, realtime);
    let run = |set: &[(usize, f64)]| Run::new(Module::Smooth, SR, set).mono(&x);
    let (y, removed) = (run(&[mode, (smooth::ESS, 100.0)]), run(&[mode, (smooth::ESS, 100.0), (smooth::DELTA, 1.0)]));
    let part = |v: &[f32], from: usize| rms(&v[from..from + 5000]);
    let change = |from: usize| part(&y, from + late) - part(&x, from);
    println!("realtime {realtime}: hiss {:.1} dB, body {:.2} dB", change(65500), change(54000));
    assert!(change(65500) < -5.0 && change(54000).abs() < 0.3);
    // What is heard plus what was removed is the input.
    let worst = (late..96000).map(|i| (y[i] + removed[i] - x[i - late]).abs()).fold(0.0, f32::max);
    assert!(worst < 1e-5, "{worst}");
    // How long an "s" plays before it is well under way down
    let level = |v: &[f32], at: usize| rms(&v[at..at + 96]);
    let caught = (0..60).find(|k| level(&y, 64000 + late + k * 48) < level(&x, 64000 + k * 48) - 4.0).unwrap();
    println!("realtime {realtime}: 4 dB down after {caught} ms");
    assert!(caught <= 4);
    }
}

#[test]
fn chain_adds_nothing_of_its_own() {
    let on = |m: Module, on: bool| (m.chain_base() + m.bypass(), !on as u8 as f64);
    let x = pink(24000, -12.0);
    // All modules idle or off, in every order: the input, late by the reported latency.
    let harmless = [
        on(Module::Smooth, true), (Module::Smooth.chain_base() + smooth::ESS, 0.0),
        (Module::Smooth.chain_base() + smooth::HARSH, 0.0), (Module::Comp.chain_base() + comp::RATIO, 1.0),
        (Module::Comp.chain_base() + comp::LOOKAHEAD, 3.0),
    ];
    for order in [0, 9, 23] {
        let mut set = harmless.to_vec();
        set.push((rack::ORDER, order as f64));
        let mut r = Run::chain(&set);
        let n = r.rack.latency();
        assert_eq!(n, 1024 + 240);
        let y = r.mono(&x);
        assert!(y[n..] == x[..x.len() - n], "order {order}");
    }
    assert_eq!(Run::chain(&[]).rack.latency(), 0);
    let s = Module::Smooth.chain_base();
    assert_eq!(Run::chain(&[(s + smooth::BYPASS, 0.0), (s + smooth::REALTIME, 1.0)]).rack.latency(), 0);
    assert_eq!(orders()[0], [0, 7, 1, 2, 3, 4, 5, 6]);
    assert_eq!(orders().len(), 40320);
    assert_eq!(rack::chain_defs()[rack::ORDER].format(rack::DEFAULT_ORDER as f64), "Gate > Pop > Smooth > EQ > Comp > Tape > Limiter > Clip");
    assert_eq!(rack::chain_defs()[rack::ORDER].default, rack::DEFAULT_ORDER as f64);
    // Projects from before Tape and Limiter count on the first 24.
    assert!(orders()[..24].windows(2).all(|w| w[0] < w[1] && w[0][5..] == [4, 5, 6]));
    assert_eq!(orders()[13], [2, 0, 7, 3, 1, 4, 5, 6]);
    assert_eq!(orders().iter().collect::<std::collections::HashSet<_>>().len(), 40320);
    for m in MODULES {
        let first = &rack::chain_defs()[m.chain_base()];
        assert!(first.name.starts_with(m.name()), "{}", first.name);
    }
}

#[test]
fn chain_order_matters_and_keeps_the_key_in_time() {
    let (e, c) = (Module::Eq.chain_base(), Module::Comp.chain_base());
    // Boosting before the compressor works it harder than boosting after it.
    let x = sine(48000, 1000.0, SR, -20.0);
    let level = |order: [usize; 8]| {
        let place = orders().iter().position(|o| *o == order).unwrap() as f64;
        let set = [(rack::ORDER, place), (e + eq::ON, 1.0), (e + eq::FREQ, 1000.0), (e + eq::GAIN, 12.0), (c + comp::RATIO, 10.0)];
        tone(&Run::chain(&set).mono(&x), 1000.0, SR)
    };
    let (before, after) = (level([0, 1, 2, 3, 4, 5, 6, 7]), level([0, 2, 1, 3, 4, 5, 6, 7]));
    assert!(after > before + 5.0, "{before} {after}");

    // Behind Smooth's delay, an external key must still act on the audio it arrived with.
    let place = orders().iter().position(|o| *o == [3, 0, 1, 2, 4, 5, 6, 7]).unwrap() as f64;
    let s = Module::Smooth.chain_base();
    let set = [
        (rack::ORDER, place), (s + smooth::BYPASS, 0.0), (s + smooth::ESS, 0.0), (s + smooth::HARSH, 0.0),
        (c + comp::KEY_SOURCE, 1.0), (c + comp::ATTACK, 0.05),
    ];
    let mut r = Run::chain(&set);
    let y: Vec<f32> = (0..12000).map(|i| r.tick([0.5; 2], [if i >= 6000 { 1.0 } else { 0.0 }; 2])[0]).collect();
    let at = (3000..12000).find(|&i| y[i] < 0.45).unwrap();
    assert!((7024..7030).contains(&at), "{at}");

    // Reordering while playing dips to silence and back without a jump.
    let mut r = Run::chain(&[]);
    let mut y = r.mono(&x[..4800]);
    r.rack.set_params(&values(rack::chain_defs(), &[(rack::ORDER, 5.0)]));
    y.extend(r.mono(&x[4800..9600]));
    let step = y.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
    assert!(step < 0.015, "{step}");
}

#[test]
fn everything_survives_garbage_and_extremes() {
    let mut racks = Vec::new();
    for ext in [0.0, 1.0] {
        for m in [Module::Eq, Module::Comp, Module::Smooth, Module::Tape, Module::Limiter] {
            let mut v: Values = std::array::from_fn(|i| m.all_defs().get(i).map_or(0.0, |d| d.host_max() * ext));
            v[m.bypass()] = 0.0;
            if m == Module::Tape {
                v[tape::HISS] = 0.0; // it is meant to go on
            }
            (0..eq::BANDS).filter(|_| m == Module::Eq).for_each(|b| v[b * eq::PER_BAND] = 1.0);
            racks.push((m.name(), m.all_defs(), Rack::single(m, 44100.0, &v)));
        }
        let defs = rack::chain_defs();
        let mut v: Values = std::array::from_fn(|i| defs.get(i).map_or(0.0, |d| d.host_max() * ext));
        MODULES.iter().for_each(|m| v[m.chain_base() + m.bypass()] = 0.0);
        v[rack::CHAIN_BYPASS] = 0.0;
        v[Module::Tape.chain_base() + tape::HISS] = 0.0;
        // With every volume at its maximum, the difference itself is astronomically loud.
        v[rack::chain_delta()] = 0.0;
        MODULES.iter().filter_map(|m| Some(m.chain_index(m.delta()?))).for_each(|i| v[i] = 0.0);
        racks.push(("Chain", defs, Rack::chain(44100.0, &v)));
    }
    for (name, defs, rack) in &mut racks {
        let shared = Shared::new(defs);
        let mut last = [0f32; 2];
        for i in 0..60000 {
            let s = match i % 97 { 0 => f32::NAN, 1 => f32::INFINITY, _ if i < 20000 => (i as f32 * 0.02).sin(), _ => 0.0 };
            let x = if i < 20000 { [s, -s] } else { [0.0; 2] };
            last = rack.tick(x, x, &shared);
            assert!(last[0].is_finite() && last[1].is_finite() && last[0].abs() < 1e6, "{name}: {last:?}");
        }
        assert!(last[0].abs() < 1e-3, "{name} rings on: {last:?}");
    }
}

#[test]
fn is_cheap_enough() {
    let x = pink(480000, -14.0);
    let e = |b: usize, i: usize| b * eq::PER_BAND + i;
    let all_bands: Vec<_> = (0..8).flat_map(|b| [(e(b, eq::ON), 1.0), (e(b, eq::GAIN), 3.0), (e(b, eq::DYNAMIC), -6.0)]).collect();
    let base = Module::Eq.chain_base();
    let mut chain: Vec<_> = all_bands.iter().map(|&(i, v)| (base + i, v)).collect();
    chain.extend(MODULES.map(|m| (m.chain_base() + m.bypass(), 0.0)));
    // Per cent of one core. A slow machine may be given more.
    let limit = std::env::var("DOPE_SPEED_LIMIT").map_or(25.0, |v| v.parse().unwrap());
    let mut dear = vec![];
    for (name, mut r) in [
        ("Comp", Run::new(Module::Comp, SR, &[])), ("EQ, 8 dynamic bands", Run::new(Module::Eq, SR, &all_bands)),
        ("Smooth", Run::new(Module::Smooth, SR, &[])),
        ("Smooth, realtime", Run::new(Module::Smooth, SR, &[(smooth::REALTIME, 1.0), (smooth::HARSH, 100.0), (smooth::ESS_SENSE, 100.0)])), ("Chain, all on", Run::chain(&chain)),
        ("Tape", Run::new(Module::Tape, SR, &[(tape::WOW, 50.0), (tape::HISS, 50.0)])),
        ("Limiter", Run::new(Module::Limiter, SR, &[(limiter::DRIVE, 12.0)])),
        ("Pop", Run::new(Module::Pop, SR, &[])),
        ("Clip", Run::new(Module::Clip, SR, &[(clip::DRIVE, 12.0)])),
    ] {
        // The fastest of three: whatever else the machine is doing can only add to it.
        let load = (0..3).map(|_| {
            let t = std::time::Instant::now();
            r.mono(&x);
            t.elapsed().as_secs_f64() / 10.0 * 100.0
        }).fold(f64::MAX, f64::min);
        println!("{name}: {load:.2} % of one core");
        if load >= limit {
            dear.push(name);
        }
    }
    assert!(dear.is_empty(), "too slow: {dear:?}");
}

/// Largest value of the wave through these samples, looking 8 times between each two.
/// These sounds are full of clicks up to the very edge of the spectrum, where no practical meter is
/// exact. Checked against an exact one, recordings that end at 20 kHz stay within 0.1 dB.
const TIGHT: f32 = 0.25;
fn true_peak(x: &[f32]) -> f32 {
    const N: isize = 100; // sharper than the plugin's own
    let mut top = 0f64;
    let most = x.iter().fold(0f32, |a, b| a.max(b.abs()));
    for i in N as usize..x.len() - N as usize {
        if x[i].abs() < most * 0.4 {
            continue;
        }
        for part in 0..8 {
            let t0 = part as f64 / 8.0;
            let y: f64 = (1 - N..=N).map(|k| {
                let t = k as f64 - t0;
                let s = if t.abs() < 1e-9 { 1.0 } else { (std::f64::consts::PI * t).sin() / (std::f64::consts::PI * t) };
                x[(i as isize + k) as usize] as f64 * s * (0.5 + 0.5 * (std::f64::consts::PI * t / N as f64).cos())
            }).sum();
            top = top.max(y.abs());
        }
    }
    20.0 * (top.max(1e-9) as f32).log10()
}

#[test]
fn limiter_leaves_quiet_sound_alone_and_follows_its_curve() {
    let x = pink(24000, -34.0);
    let rates = [(44100.0, 1.0), (48000.0, 0.0), (96000.0, 1.0), (192000.0, 1.0)];
    for (mode, (fs, on)) in [0.0, 1.0].into_iter().flat_map(|m| rates.map(|r| (m, r))) {
        let mut r = Run::new(Module::Limiter, fs, &[(limiter::CEILING_ON, on), (limiter::MODE, mode)]);
        let n = r.rack.latency();
        assert_eq!(n, limiter::latency(fs, on > 0.5, mode < 0.5));
        let y = r.mono(&x);
        assert!(y[n..] == x[..x.len() - n], "{fs}");
    }
    let points = [(-4.0, -20.0), (-10.0, -12.0), (0.0, -30.0)];
    for (mode, (level, threshold)) in [0.0, 1.0].into_iter().flat_map(|m| points.map(|p| (m, p))) {
        let set = [(limiter::MODE, mode), (limiter::THRESHOLD, threshold as f64), (limiter::COLOUR, 0.0), (limiter::CEILING_ON, 0.0)];
        let got = tone(&Run::new(Module::Limiter, SR, &set).mono(&sine(48000, 1000.0, SR, level)), 1000.0, SR) as f32 - level;
        let want = limiter::gain_db(level, threshold);
        assert!((got - want).abs() < 0.4, "{level} over {threshold}: {got} for {want}");
    }
}

#[test]
fn limiter_colours_only_as_it_works() {
    let run = |level: f32, colour: f64, hz: f64| {
        let set = [(limiter::MODE, 1.0), (limiter::THRESHOLD, -20.0), (limiter::COLOUR, colour), (limiter::CEILING_ON, 0.0)];
        Run::new(Module::Limiter, SR, &set).mono(&sine(48000, hz, SR, level))
    };
    let part = |x: &[f32], hz: f64, n: f64| tone(x, hz * n, SR) - tone(x, hz, SR);
    let mut last = -200.0;
    for level in [-30.0, -18.0, -12.0, -6.0] {
        let y = run(level, 50.0, 1000.0);
        let (second, third) = (part(&y, 1000.0, 2.0), part(&y, 1000.0, 3.0));
        println!("bridge at {level} dB: level {:.1}, 2nd {second:.1} dB, 3rd {third:.1} dB", tone(&y, 1000.0, SR));
        assert!(third > last);
        last = third.max(-150.0);
    }
    let clean = part(&run(-6.0, 0.0, 1000.0), 1000.0, 3.0);
    let full = part(&run(-6.0, 100.0, 1000.0), 1000.0, 3.0);
    println!("third harmonic: colour 0 {clean:.1} dB, 100 {full:.1} dB");
    assert!(clean < -65.0 && full > last + 6.0);
    // 7 kHz: harmonics above 24 kHz must not fold back. 5th is 35 kHz and would land on 13 kHz.
    let fold = part(&run(-6.0, 100.0, 7000.0), 7000.0, 13.0 / 7.0);
    println!("folded back: {fold:.1} dB");
    assert!(fold < -75.0);
}

#[test]
fn limiter_ceiling_holds_true_peaks() {
    let mut x = pink(48000, -8.0);
    let mut edge = x.clone();
    for i in 0..x.len() {
        let t = (i % 12000) as f32 / SR as f32;
        x[i] += (t * 340.0).sin() * (-t * 20.0).exp() * 1.6; // drum hits
        // Clicks whose true peak lies between the samples
        if i % 7001 < 12 { x[i] += if i % 4 < 2 { 1.5 } else { -1.5 }; }
        if i % 5003 == 0 { x[i] += 2.0; }
        if i % 7001 < 12 { edge[i] += if i % 2 == 0 { 1.5 } else { -1.5 }; }
    }
    for fs in [44100.0, 48000.0, 96000.0] {
        for (ceiling, makeup, mode) in [(-1.0, 0.0, 1.0), (-6.0, 12.0, 1.0), (-1.0, 0.0, 0.0), (-6.0, 12.0, 0.0)] {
            let set = [(limiter::MODE, mode), (limiter::CEILING, ceiling), (limiter::MAKEUP, makeup), (limiter::ATTACK, 10.0)];
            let y = Run::new(Module::Limiter, fs, &set).mono(&x);
            let (top, samples) = (true_peak(&y), db(y.iter().fold(0.0, |a, b| a.max(b.abs()))));
            println!("{fs}, mode {mode}: ceiling {ceiling}, true peak {top:.2}, samples {samples:.2}");
            // Bursts at exactly half the sample rate, where even true-peak meters disagree
            let y = Run::new(Module::Limiter, fs, &set).mono(&edge);
            println!("    at the very edge of the spectrum {:.2}", true_peak(&y));
            assert!(true_peak(&y) < ceiling as f32 + 0.5);
            assert!(top < ceiling as f32 + TIGHT && samples <= ceiling as f32);
            // Clean has seen to the peaks before they get here
            assert!(mode < 0.5 || top > ceiling as f32 - 0.6);
        }
    }
}

#[test]
fn tape_sounds_as_drawn() {
    for (speed, wear, bump) in [(0.0, 0.0, 100.0), (1.0, 0.0, 50.0), (2.0, 60.0, 0.0)] {
        let set = [(tape::SPEED, speed), (tape::WEAR, wear), (tape::BUMP, bump), (tape::MATCH, 0.0)];
        let machine = tape::Machine::from_values(&|i| set.iter().find(|s| s.0 == i).map_or(tape::DEFS[i].default, |s| s.1));
        for hz in [30.0, 60.0, 120.0, 1000.0, 5000.0, 10000.0, 15000.0] {
            let got = tone(&Run::new(Module::Tape, SR, &set).mono(&sine(48000, hz, SR, -50.0)), hz, SR) + 50.0;
            let want = machine.response_db(hz);
            assert!((got - want).abs() < 0.35, "speed {speed}, {hz} Hz: {got:.2} for {want:.2}");
        }
    }
    let x = pink(24000, -12.0);
    for (i, v) in [(tape::MIX, 0.0), (tape::BYPASS, 1.0)] {
        let mut r = Run::new(Module::Tape, SR, &[(i, v), (tape::WOW, 100.0)]);
        let n = r.rack.latency();
        let y = r.mono(&x);
        assert!(y[n..] == x[..x.len() - n]);
    }
}

#[test]
fn tape_saturates_like_tape() {
    for mode in [0.0, 1.0] {
        saturates_like_tape(mode);
    }
}
fn saturates_like_tape(mode: f64) {
    let run = |set: &[(usize, f64)], hz: f64, level: f32| {
        Run::new(Module::Tape, SR, &[set, &[(tape::MODE, mode)]].concat()).mono(&sine(48000, hz, SR, level))
    };
    println!("{}", tape::MODES[mode as usize]);
    let third = |x: &[f32], hz: f64| tone(x, hz * 3.0, SR) - tone(x, hz, SR);
    let mut last = -200.0;
    for drive in [-12.0, 0.0, 12.0, 24.0] {
        let y = run(&[(tape::DRIVE, drive)], 300.0, -12.0);
        println!("tape drive {drive}: level {:.1} dB, 3rd {:.1} dB", tone(&y, 300.0, SR), third(&y, 300.0));
        assert!(third(&y, 300.0) > last + 3.0 && (tone(&y, 300.0, SR) + 12.0).abs() < if mode < 0.5 { 0.45 } else { 0.3 });
        last = third(&y, 300.0);
    }
    // Highs give in first, more so on slow tape.
    let squash = |speed: f64, hz: f64| {
        let set = [(tape::SPEED, speed), (tape::DRIVE, 12.0), (tape::MATCH, 0.0)];
        tone(&run(&set, hz, -10.0), hz, SR) - tone(&run(&set, hz, -50.0), hz, SR) - 40.0
    };
    let (low, slow, fast) = (squash(0.0, 300.0), squash(0.0, 8000.0), squash(2.0, 8000.0));
    println!("squashed: 300 Hz {low:.1} dB, 8 kHz {slow:.1} dB at 7.5 ips, {fast:.1} dB at 30 ips");
    assert!(slow < low - 3.0 && slow < fast - 2.0);
    let y = run(&[(tape::DRIVE, 12.0)], 7000.0, -6.0);
    let fold = tone(&y, 13000.0, SR) - tone(&y, 7000.0, SR);
    println!("folded back: {fold:.1} dB");
    assert!(fold < -70.0);

    // Moving any control while playing must not click.
    for i in [tape::SPEED, tape::DRIVE, tape::BIAS, tape::BUMP, tape::WEAR, tape::WOW, tape::MIX, tape::OUTPUT, tape::MODE] {
        let mut r = Run::new(Module::Tape, SR, &[]);
        let long: Vec<f32> = sine(24000, 220.0, SR, -12.0);
        let mut y = r.mono(&long[..12000]);
        let def = &Module::Tape.all_defs()[i];
        r.rack.set_params(&values(Module::Tape.all_defs(), &[(i, if i == tape::DRIVE || i == tape::OUTPUT { 6.0 } else { def.max })]));
        y.extend(r.mono(&long[12000..]));
        let kink = |v: &[f32]| v.windows(3).map(|w| (w[2] - 2.0 * w[1] + w[0]).abs()).fold(0.0, f32::max);
        let (calm, moving) = (kink(&y[4800..11000]), kink(&y[11900..]));
        assert!(moving < calm * 2.6 + 0.001, "{}: {moving} against {calm}", def.name);
    }
}

#[test]
fn chain_ends_in_tape_and_limiter() {
    let (t, l) = (Module::Tape.chain_base(), Module::Limiter.chain_base());
    let on = [(t + tape::BYPASS, 0.0), (l + limiter::BYPASS, 0.0), (t + tape::DRIVE, 12.0), (l + limiter::MAKEUP, 12.0)];
    let mut r = Run::chain(&on);
    assert_eq!(r.rack.latency(), tape::latency(SR) + limiter::latency(SR, true, true));
    let y = r.mono(&pink(48000, -8.0));
    let top = true_peak(&y);
    println!("chain into the limiter: true peak {top:.2} dB");
    assert!((-1.6..-0.9).contains(&top));
}

#[test]
fn delta_plays_only_what_changes() {
    let x = pink(24000, -12.0);
    let e = Module::Eq;
    let cases: [(Module, Vec<(usize, f64)>, f32); 7] = [
        (Module::Pop, vec![(pop::OUTPUT, 6.0), (pop::SENSITIVITY, 100.0), (pop::FREQUENCY, 400.0)], lin(6.0)),
        (Module::Clip, vec![(clip::DRIVE, 6.0), (clip::CEILING, -12.0)], lin(6.0)),
        (Module::Gate, vec![(1, -12.0), (dope::params::OUTPUT, 6.0)], lin(6.0)),
        (e, vec![(eq::ON, 1.0), (eq::FREQ, 1000.0), (eq::GAIN, 9.0), (eq::OUTPUT, 6.0)], lin(6.0)),
        (Module::Comp, vec![(comp::THRESHOLD, -30.0), (comp::OUTPUT, 6.0), (comp::LOOKAHEAD, 3.0)], lin(6.0)),
        (Module::Tape, vec![(tape::DRIVE, 6.0), (tape::MATCH, 0.0)], lin(6.0)),
        (Module::Limiter, vec![(limiter::THRESHOLD, -30.0), (limiter::MAKEUP, 6.0), (limiter::CEILING, 0.0)], lin(6.0)),
    ];
    for (m, set, gain) in cases {
        let mut plain = Run::new(m, SR, &set);
        let n = plain.rack.latency();
        let y = plain.mono(&x);
        let on = [&set[..], &[(m.delta().unwrap(), 1.0)]].concat();
        let d = Run::new(m, SR, &on).mono(&x);
        let worst = (n..x.len()).map(|i| (y[i] - d[i] - x[i - n] * gain).abs()).fold(0.0, f32::max);
        println!("{} delta: {:.1} dB against {:.1} dB, off by {worst:.1e}", m.name(), rms(&d), rms(&y));
        assert!(worst < 2e-6 && rms(&d) > -60.0, "{}", m.name());
        // Bypassed, there is no difference to play, and the sound goes through.
        let off = [&on[..], &[(m.bypass(), 1.0)]].concat();
        assert!(Run::new(m, SR, &off).mono(&x)[n..] == x[..x.len() - n]);
    }
    // Volume alone is not a change.
    let quiet = [(comp::THRESHOLD, 0.0), (comp::OUTPUT, 12.0), (Module::Comp.delta().unwrap(), 1.0)];
    assert!(rms(&Run::new(Module::Comp, SR, &quiet).mono(&pink(9600, -40.0))) < -115.0);

    let all = rack::chain_delta();
    assert_eq!(rack::chain_defs()[all].name, "Delta");
    let c = |m: Module, i: usize| m.chain_index(i);
    let idle = [(all, 1.0), (c(Module::Comp, comp::THRESHOLD), 0.0), (c(Module::Comp, comp::OUTPUT), 6.0), (rack::CHAIN_OUTPUT, 6.0)];
    assert!(rms(&Run::chain(&idle).mono(&pink(9600, -40.0))) < -110.0);
    let one = [(c(e, e.delta().unwrap()), 1.0), (c(e, eq::ON), 1.0), (c(e, eq::GAIN), 12.0), (c(e, eq::FREQ), 1000.0)];
    let y = Run::chain(&one).mono(&sine(48000, 1000.0, SR, -40.0));
    assert!((tone(&y, 1000.0, SR) + 40.0 - 20.0 * (lin(12.0) as f64 - 1.0).log10()).abs() < 0.1);
    for m in MODULES {
        for (i, def) in m.all_defs().iter().enumerate() {
            assert_eq!(rack::chain_defs()[c(m, i)].name, format!("{} {}", m.name(), def.name));
        }
    }
}

#[test]
fn equaliser_bands_keep_their_own_time() {
    // A tone that jumps up by 30 dB for a second, and back.
    let x: Vec<f32> = sine(144000, 1000.0, SR, 0.0).iter().enumerate()
        .map(|(i, s)| s * lin(if (48000..96000).contains(&i) { -10.0 } else { -40.0 })).collect();
    let run = |attack: f64, release: f64| {
        let set = [
            (eq::ON, 1.0), (eq::FREQ, 1000.0), (eq::DYNAMIC, -12.0), (eq::THRESHOLD, -40.0),
            (eq::ATTACK, attack), (eq::RELEASE, release),
        ];
        let y = Run::new(Module::Eq, SR, &set).mono(&x);
        // Reduction every millisecond, from the peaks of the tone
        let peak = |v: &[f32], ms: usize| v[ms * 48..ms * 48 + 48].iter().fold(0f32, |a, b| a.max(b.abs()));
        let g: Vec<f32> = (0..2990).map(|ms| db(peak(&y, ms)) - db(peak(&x, ms))).collect();
        let (rest, deep) = (g[990], g[1990]);
        let part = |ms: usize| (g[ms] - rest) / (deep - rest);
        let down = (1000..2000).find(|&ms| part(ms) > 0.9).unwrap_or(2000) - 1000;
        // (the last moment, as the filter itself rings for a little while after such a drop)
        let up = (2000..2990).rev().find(|&ms| part(ms) > 0.1).unwrap_or(2000) - 2000;
        println!("attack {attack}, release {release}: down in {down} ms, back in {up} ms");
        (down as f64, up as f64)
    };
    let (usual, quick, slow) = (run(11.5, 207.0), run(1.0, 40.0), run(200.0, 800.0));
    assert!(quick.0 < 8.0 && (100.0..260.0).contains(&slow.0) && usual.0 < 25.0);
    assert!(quick.1 < 90.0 && (120.0..300.0).contains(&usual.1) && slow.1 > 500.0);
}

#[test]
fn clip_is_transparent_below_its_knee_and_holds_true_peaks() {
    let x = pink(24000, -34.0);
    for (fs, on) in [(44100.0, 1.0), (48000.0, 0.0), (96000.0, 1.0), (192000.0, 1.0)] {
        let mut r = Run::new(Module::Clip, fs, &[(clip::TRUE_PEAK, on)]);
        let n = r.rack.latency();
        assert_eq!(n, clip::latency(fs, on > 0.5));
        assert!(r.mono(&x)[n..] == x[..x.len() - n], "{fs}");
    }
    // The curve: straight, then never past the ceiling, softer with more knee
    for knee in [0.0, 6.0, 18.0] {
        let out: Vec<f32> = (-400..=240).map(|l| l as f32 * 0.1).map(|l| l + clip::gain_db(l, -6.0, knee)).collect();
        assert!(out.windows(2).all(|w| w[1] >= w[0] - 1e-4) && *out.last().unwrap() <= -5.999);
        assert_eq!(clip::gain_db(-6.1 - knee, -6.0, knee), 0.0);
        assert!((out.last().unwrap() + 6.0).abs() < 0.05);
    }
    // Hard clipping of a high tone: what folds back, and how a knee tames the overtones
    for knee in [0.0, 6.0, 18.0] {
        let run = |hz: f64| {
            let set = [(clip::DRIVE, 6.0), (clip::KNEE, knee), (clip::TRUE_PEAK, 0.0)];
            Run::new(Module::Clip, SR, &set).mono(&sine(48000, hz, SR, -3.0))
        };
        let (y, high) = (run(1000.0), run(7000.0));
        let part = |y: &[f32], hz: f64, at: f64| tone(y, at, SR) - tone(y, hz, SR);
        println!("clip knee {knee}: 5th {:.1} dB, 11th {:.1} dB, folded back {:.1} dB", part(&y, 1000.0, 5000.0),
            part(&y, 1000.0, 11000.0), part(&high, 7000.0, 13000.0));
        assert!(part(&high, 7000.0, 13000.0) < -45.0);
    }
    let mut hits = pink(48000, -10.0);
    for (i, s) in hits.iter_mut().enumerate() {
        let t = (i % 12000) as f32 / SR as f32;
        *s += (t * 340.0).sin() * (-t * 20.0).exp() * 1.4;
        if i % 7001 < 12 { *s += if i % 4 < 2 { 1.2 } else { -1.2 }; }
    }
    for fs in [44100.0, 48000.0, 96000.0] {
        for (ceiling, drive) in [(-1.0, 0.0), (-6.0, 12.0)] {
            for on in [1.0, 0.0] {
                let set = [(clip::CEILING, ceiling), (clip::DRIVE, drive), (clip::TRUE_PEAK, on), (clip::KNEE, 0.0)];
                let mut r = Run::new(Module::Clip, fs, &set);
                let (top, n) = (true_peak(&r.mono(&hits)), r.rack.latency());
                r.mono(&vec![0.0; n + 400]); // the meter reports a little later
                let shown = f32::from_bits(r.shared.peaks[2].load(std::sync::atomic::Ordering::Relaxed));
                println!("{fs}: clip at {ceiling}, drive {drive}, true peak held {on}: {top:.2}, meter says {shown:.2}");
                assert!((shown - top).abs() < TIGHT && (on < 0.5 || top < ceiling as f32 + TIGHT), "{shown} {top}");
            }
        }
    }
}

/// Moving any control while playing must not click.
#[test]
fn clip_and_limiter_controls_glide() {
    let l = |i: usize| (Module::Limiter, i);
    let c = |i: usize| (Module::Clip, i);
    for (m, i) in [
        c(clip::DRIVE), c(clip::CEILING), c(clip::KNEE), c(clip::MIX), l(limiter::DRIVE), l(limiter::THRESHOLD),
        l(limiter::MIX), l(limiter::MAKEUP), l(limiter::CEILING),
        (Module::Pop, pop::FREQUENCY), (Module::Pop, pop::MAX_CUT), (Module::Pop, pop::MIX), (Module::Pop, pop::OUTPUT),
    ] {
        let defs = m.all_defs();
        let mut r = Run::new(m, SR, &[]);
        let long: Vec<f32> = sine(24000, 220.0, SR, -12.0);
        let mut y = r.mono(&long[..12000]);
        let to = if matches!(defs[i].name, "Drive" | "Makeup") { 6.0 } else { defs[i].min };
        r.rack.set_params(&values(defs, &[(i, to)]));
        y.extend(r.mono(&long[12000..]));
        let kink = |v: &[f32]| v.windows(3).map(|w| (w[2] - 2.0 * w[1] + w[0]).abs()).fold(0.0, f32::max);
        // A clipped wave has corners of its own; moving must not add worse ones.
        let (before, moving, after) = (kink(&y[4800..11000]), kink(&y[11900..20000]), kink(&y[20000..]));
        println!("moving {} {}: {before:.4} {moving:.4} {after:.4}", m.name(), defs[i].name);
        assert!(moving < before.max(after) * 1.5 + 0.002);
    }
}

#[test]
fn chain_parameters_keep_their_places() {
    let names: Vec<_> = rack::chain_defs().iter().map(|d| d.name).collect();
    for (i, name) in [(26, "EQ Band 1 On"), (125, "Tape Speed"), (173, "Limiter Delta"), (174, "Delta"), (175, "Tape Mode"),
        (176, "Limiter Mode"), (177, "Clip Drive"), (183, "Clip Delta"), (184, "Pop Sensitivity"), (192, "Pop Delta")] {
        assert_eq!(names[i], name);
    }
    assert_eq!(rack::order(rack::DEFAULT_ORDER as f64), [0, 7, 3, 1, 2, 4, 5, 6]);
}

#[test]
fn pop_ducks_bursts_of_air_and_nothing_else() {
    // A deep voice: 95 Hz and its overtones, in words, with a pop in front of every other one.
    let level = |t: f32| (1.0 - (-t * 60.0).exp()) * if t < 0.35 { 1.0 } else { (-(t - 0.35) * 40.0).exp() };
    let voice = |fs: f64| -> Vec<f32> {
        (0..(fs * 4.0) as usize).map(|i| {
            let t = i as f64 / fs;
            let word = (1..30).map(|n| (TAU * 95.0 * n as f64 * t).sin() as f32 * 0.12 / (1.0 + (n as f32 - 5.0).abs() * 0.3)).sum::<f32>();
            word * level((t % 0.5) as f32)
        }).collect()
    };
    let air = |fs: f64, part: f32| -> Vec<f32> {
        (0..(fs * 4.0) as usize).map(|i| {
            let t = (i as f64 / fs + 0.03) % 1.0;
            ((TAU * 50.0 * t).sin() * (t / 0.005).min(1.0) * (-t / 0.04).exp()) as f32 * part
        }).collect()
    };
    let low = |x: &[f32], fs: f64| -> f64 { [30.0, 40.0, 50.0, 60.0, 70.0].iter().map(|f| 10f64.powf(tone(x, *f, fs) / 10.0)).sum::<f64>() };
    for (fs, realtime) in [(44100.0, 0.0), (48000.0, 0.0), (96000.0, 0.0), (48000.0, 1.0)] {
        let set = [(pop::REALTIME, realtime)];
        let v = voice(fs);
        let mut r = Run::new(Module::Pop, fs, &set);
        let n = r.rack.latency();
        assert_eq!(n, pop::latency(fs, realtime > 0.5));
        assert!(r.mono(&v)[n..] == v[..v.len() - n], "the voice must pass untouched");
        let x: Vec<f32> = v.iter().zip(air(fs, 0.5)).map(|(a, b)| a + b).collect();
        let y = Run::new(Module::Pop, fs, &set).mono(&x);
        let left: Vec<f32> = y[n..].iter().zip(&v).map(|(a, b)| a - b).collect();
        let less = 10.0 * (low(&left, fs) / low(&air(fs, 0.5), fs)).log10();
        println!("{fs}, realtime {realtime}: pops {less:.1} dB");
        assert!(less < if realtime > 0.5 { -5.0 } else { -12.0 });
    }
    // A steady bass is not a pop either, once it has been there for a moment.
    let y = Run::new(Module::Pop, SR, &[]).mono(&sine(144000, 50.0, SR, -12.0));
    assert!((tone(&y, 50.0, SR) + 12.0).abs() < 0.2, "{}", tone(&y, 50.0, SR));
}

#[test]
fn pop_shares_smooths_delay_in_the_chain() {
    let (p, s) = (Module::Pop.chain_base(), Module::Smooth.chain_base());
    let on = [(p + pop::BYPASS, 0.0), (s + smooth::BYPASS, 0.0), (s + smooth::ESS, 0.0), (s + smooth::HARSH, 0.0)];
    let place = |o: [usize; 8]| (rack::ORDER, orders().iter().position(|x| *x == o).unwrap() as f64);
    let x: Vec<f32> = pink(96000, -50.0).iter().enumerate().map(|(i, s)| {
        let t = (i % 24000) as f64 / SR;
        s + ((TAU * 50.0 * t).sin() * (t / 0.005).min(1.0) * (-t / 0.04).exp() * 0.5) as f32
    }).collect();
    for fs in [44100.0, 48000.0, 88200.0, 96000.0, 192000.0] {
        let v = values(rack::chain_defs(), &on);
        assert_eq!(Rack::chain(fs, &v).latency(), smooth::frame(fs), "{fs}");
    }
    let run = |set: &[(usize, f64)]| {
        let mut r = Run::chain(&[&on[..], set].concat());
        let n = r.rack.latency();
        (r.mono(&x)[n..].to_vec(), n)
    };
    // Next to each other, in either order, the result is that of Pop on its own.
    let mut alone = Run::new(Module::Pop, SR, &[]);
    let n = alone.rack.latency();
    let alone = alone.mono(&x)[n..].to_vec();
    for o in [[0, 7, 3, 1, 2, 4, 5, 6], [0, 3, 7, 1, 2, 4, 5, 6], [0, 7, 4, 3, 1, 2, 5, 6]] {
        let (y, n) = run(&[place(o)]);
        let far = y.iter().zip(&alone).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        println!("shared, {o:?}: {n} samples, off by {far:.1e}, pops at {:.1} dB instead of {:.1}", rms(&y), rms(&x));
        assert!(n == smooth::frame(SR) && far < 3e-3 && rms(&y) < rms(&x) - 6.0);
    }
    // Apart, or without Smooth, it brings its own delay.
    assert_eq!(run(&[place([7, 0, 3, 1, 2, 4, 5, 6])]).1, smooth::frame(SR) + pop::latency(SR, false));
    assert_eq!(run(&[(s + smooth::BYPASS, 1.0)]).1, pop::latency(SR, false));
    assert_eq!(run(&[(s + smooth::REALTIME, 1.0)]).1, pop::latency(SR, false));
    assert_eq!(run(&[(p + pop::REALTIME, 1.0)]).1, smooth::frame(SR));
    // Its Delta and the chain's still line up.
    let calm = (Module::Comp.chain_base() + comp::BYPASS, 1.0);
    let d = run(&[calm, (Module::Pop.chain_index(Module::Pop.delta().unwrap()), 1.0)]).0;
    let y = run(&[calm]).0;
    let off = d.iter().zip(&y).zip(&x).map(|((d, y), x)| (y - d - x).abs()).fold(0.0, f32::max);
    assert!(off < 1e-5, "{off}");
    let all: Vec<_> = MODULES.iter().map(|m| (m.chain_base() + m.bypass(), 0.0)).collect();
    println!("chain with everything on: {:.1} ms", Run::chain(&all).rack.latency() as f64 / SR * 1000.0);
}

/// Everything in `y` that is not one of these tones, in dB below them, over the second half.
fn dirt(y: &[f32], tones: &[f64]) -> f32 {
    let mut rest: Vec<f64> = y[y.len() / 2..].iter().map(|s| *s as f64).collect();
    let n = rest.len() as f64;
    let whole = rest.iter().map(|s| s * s).sum::<f64>();
    for hz in tones {
        let at = |i: usize| (TAU * hz * i as f64 / SR).sin_cos();
        let (s, c) = rest.iter().enumerate().fold((0.0, 0.0), |a, (i, x)| (a.0 + x * at(i).0, a.1 + x * at(i).1));
        for (i, x) in rest.iter_mut().enumerate() {
            *x -= 2.0 / n * (s * at(i).0 + c * at(i).1);
        }
    }
    (10.0 * (rest.iter().map(|s| s * s).sum::<f64>() / whole).max(1e-15).log10()) as f32
}
fn mixed(tones: &[(f64, f32)]) -> Vec<f32> {
    let parts: Vec<_> = tones.iter().map(|t| sine(96000, t.0, SR, t.1)).collect();
    (0..96000).map(|i| parts.iter().map(|p| p[i]).sum()).collect()
}

#[test]
fn smooth_and_clean_are_cleaner_than_the_originals() {
    // Whole numbers of cycles fit the measured second, so nothing leaks into the rest.
    let sounds: [(&str, Vec<(f64, f32)>); 5] = [
        ("bass", vec![(50.0, -6.0)]),
        ("tone", vec![(1000.0, -6.0)]),
        ("bass and treble", vec![(60.0, -8.0), (5000.0, -18.0)]),
        ("chord, tempered", vec![(220.0, -14.0), (277.0, -14.0), (330.0, -14.0)]),
        ("chord", vec![(220.0, -14.0), (275.0, -14.0), (330.0, -14.0)]),
    ];
    for (name, tones) in &sounds {
        let (x, only) = (mixed(tones), tones.iter().map(|t| t.0).collect::<Vec<_>>());
        let tape = |mode: f64| {
            let set = [(tape::MODE, mode), (tape::DRIVE, 12.0), (tape::MATCH, 0.0), (tape::WOW, 0.0), (tape::HISS, 0.0)];
            let y = Run::new(Module::Tape, SR, &set).mono(&x);
            (dirt(&y, &only), rms(&y[48000..]))
        };
        let limit = |mode: f64| {
            let set = [(limiter::MODE, mode), (limiter::THRESHOLD, -18.0), (limiter::CEILING_ON, 0.0)];
            let y = Run::new(Module::Limiter, SR, &set).mono(&x);
            (dirt(&y, &only), rms(&y[48000..]))
        };
        let (smooth, classic, clean, diode) = (tape(0.0), tape(1.0), limit(0.0), limit(1.0));
        println!("{name}: tape smooth {smooth:.1?} classic {classic:.1?}; limiter clean {clean:.1?} diode {diode:.1?}");
        assert!(smooth.0 < classic.0 - 6.0 && clean.0 < diode.0 - 3.0, "{name}");
    }
}

#[test]
fn chain_delta_is_output_minus_input_whatever_is_on() {
    let off = |m: Module| (m.chain_base() + m.bypass(), 1.0);
    let on = |m: Module| (m.chain_base() + m.bypass(), 0.0);
    let mut x = pink(48000, -20.0);
    for (i, s) in x.iter_mut().enumerate() {
        let t = (i % 12000) as f32 / 48000.0;
        *s = *s * 0.05 + (*s * 3.0 + (t * 330.0).sin() * 0.5) * (-t * 25.0).exp();
    }
    let mut cases: Vec<(String, Vec<(usize, f64)>)> = MODULES
        .iter()
        .map(|&m| (m.name().to_string(), MODULES.iter().map(|&k| if k == m { on(k) } else { off(k) }).collect()))
        .collect();
    cases.push(("nothing".into(), MODULES.iter().map(|&m| off(m)).collect()));
    cases.push(("everything".into(), MODULES.iter().map(|&m| on(m)).collect()));
    for (name, mut set) in cases {
        set.push((Module::Gate.chain_base() + 1, -30.0));
        let mut r = Run::chain(&set);
        let n = r.rack.latency();
        let y = r.mono(&x);
        let d = Run::chain(&[&set[..], &[(rack::chain_delta(), 1.0)]].concat()).mono(&x);
        let own = MODULES.map(|m| (m.chain_index(m.delta().unwrap_or(smooth::DELTA)), 1.0));
        let both = Run::chain(&[&set[..], &[(rack::chain_delta(), 1.0)], &own].concat()).mono(&x);
        // The part of the input that is missing from the Delta, but for volume controls all of it
        let (mut own, mut all) = (0.0, 0.0);
        (n..x.len()).for_each(|i| (own, all) = (own + (y[i] - d[i]) * x[i - n], all + x[i - n] * x[i - n]));
        let level = own / all;
        let off = (n..x.len()).map(|i| (d[i] - (y[i] - x[i - n] * level)).abs()).fold(0.0, f32::max);
        println!("chain delta, {name}: in {:.1}, out {:.1}, delta {:.1} dB, volume {level:.3}, off by {off:.1e}; with the modules' own too {:.1} dB", rms(&x), rms(&y), rms(&d), rms(&both));
        assert!(off < 1e-4 && both == d, "{name}: {off}");
    }
}
