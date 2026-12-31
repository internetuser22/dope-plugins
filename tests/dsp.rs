use dope::dsp::*;
use dope::params::{self as p, defaults, Values, DEFS};

const SR: f64 = 48000.0;

fn values(set: &[(usize, f64)]) -> Values {
    let mut v = defaults(&DEFS);
    for &(i, plain) in set {
        v[i] = DEFS[i].to_host(plain);
    }
    v
}
fn engine(set: &[(usize, f64)]) -> Engine {
    let v = values(set);
    Engine::new(Config::from_host_values(SR, &v), &v)
}
fn sine(i: usize, hz: f64, level_db: f32) -> f32 {
    (i as f64 * hz / SR * std::f64::consts::TAU).sin() as f32 * lin(level_db)
}
/// Settled gain in dB for a steady sine.
fn steady(e: &mut Engine, level: f32) -> f32 {
    let mut g = 0.0;
    for i in 0..(SR as usize * 2) {
        let s = sine(i, 1000.0, level);
        g = e.tick([s; 2], [0.0; 2]).1.gain_db;
    }
    g
}

#[test]
fn passes_loud_and_closes_on_quiet() {
    for style in 0..4 {
        let set = [(p::STYLE, style as f64), (p::RANGE, 60.0)];
        assert!(steady(&mut engine(&set), -10.0).abs() < 0.1, "style {style}");
        let g = steady(&mut engine(&set), -60.0);
        assert!((g + 60.0).abs() < 0.5, "style {style}: {g}");
    }
}

#[test]
fn ratio_matches_the_curve() {
    let set = [(p::RATIO, 2.0), (p::KNEE, 0.0), (p::HYSTERESIS, 0.0), (p::STYLE, 1.0)];
    let g = steady(&mut engine(&set), -40.0); // 10 dB under, 1:2
    assert!((g + 10.0).abs() < 1.0, "{g}");
}

#[test]
fn upward_boosts_and_ducking_cuts() {
    let up = steady(&mut engine(&[(p::STYLE, 4.0), (p::RATIO, 2.0), (p::KNEE, 0.0), (p::HYSTERESIS, 0.0)]), -20.0);
    assert!((up - 10.0).abs() < 1.0, "{up}");
    let hot = steady(&mut engine(&[(p::STYLE, 4.0), (p::RATIO, 100.0)]), -3.0);
    assert!(hot < 4.0, "ceiling: {hot}");
    let duck = steady(&mut engine(&[(p::STYLE, 5.0), (p::RANGE, 12.0)]), -10.0);
    assert!((duck + 12.0).abs() < 0.5, "{duck}");
    assert!(steady(&mut engine(&[(p::STYLE, 5.0)]), -60.0).abs() < 0.1);
}

#[test]
fn attack_hold_release_times() {
    let set = [(p::ATTACK, 10.0), (p::HOLD, 50.0), (p::RELEASE, 100.0), (p::RANGE, 60.0), (p::KNEE, 0.0)];
    let mut e = engine(&set);
    let (mut opened, mut closing, mut closed) = (None, None, None);
    let burst = 24000;
    for i in 0..72000 {
        let s = if i < burst { sine(i, 1000.0, -6.0) } else { 0.0 };
        let g = e.tick([s; 2], [0.0; 2]).1.gain_db;
        if opened.is_none() && g > -0.92 { opened = Some(i); }
        if i > burst && closing.is_none() && g < -1.0 { closing = Some(i - burst); }
        if i > burst && closed.is_none() && g < -54.0 { closed = Some(i - burst); }
    }
    let ms = |s: Option<usize>| s.expect("never happened") as f64 / SR * 1000.0;
    assert!((ms(opened) - 10.0).abs() < 1.5, "attack {}", ms(opened));
    // Detector decay adds a little before the hold starts.
    assert!((50.0..75.0).contains(&ms(closing)), "hold {}", ms(closing));
    let release = ms(closed) - ms(closing);
    assert!((85.0..115.0).contains(&release), "release {release}");
}

#[test]
fn hysteresis_keeps_an_open_gate_open() {
    let run = |hyst: f64| {
        let mut e = engine(&[(p::HYSTERESIS, hyst), (p::KNEE, 0.0), (p::HOLD, 0.0)]);
        let mut g = 0.0;
        for i in 0..96000 {
            let s = sine(i, 1000.0, if i < 24000 { -20.0 } else { -34.0 });
            g = e.tick([s; 2], [0.0; 2]).1.gain_db;
        }
        g
    };
    assert!(run(8.0) > -0.1);
    assert!(run(0.0) < -20.0);
}

#[test]
fn bypass_is_a_pure_delay_and_latency_is_true() {
    for (os, la) in [(0.0, 0.0), (0.0, 1.0), (1.0, 0.0), (2.0, 1.0)] {
        let set = [(p::BYPASS, 1.0), (p::OVERSAMPLING, os), (p::LOOKAHEAD_ON, la), (p::INPUT, 12.0)];
        let mut e = engine(&set);
        let lat = e.config().latency() as usize;
        let x: Vec<f32> = (0..8000).map(|i| sine(i, 997.0, -6.0) + sine(i, 9001.0, -20.0)).collect();
        let y: Vec<f32> = x.iter().map(|&s| e.tick([s, -s], [0.0; 2]).0[0]).collect();
        let worst = (lat + 400..8000).map(|i| (y[i] - x[i - lat]).abs()).fold(0.0, f32::max);
        let limit = if os == 0.0 { 0.0 } else { 3e-4 };
        assert!(worst <= limit, "os {os} la {la} latency {lat}: {worst}");
    }
}

#[test]
fn lookahead_opens_before_the_transient() {
    let first_ms = |la: f64| {
        let mut e = engine(&[(p::LOOKAHEAD_ON, 1.0), (p::LOOKAHEAD, la), (p::ATTACK, 3.0), (p::RANGE, 100.0)]);
        let lat = e.config().latency() as usize;
        let hit = 9600;
        let (mut got, mut want) = (0.0, 0.0);
        for i in 0..hit + lat + 48 {
            let s = if i >= hit { sine(i - hit, 2000.0, -6.0) } else { 0.0 };
            let y = e.tick([s; 2], [0.0; 2]).0[0];
            if i >= hit + lat { got += y * y; want += sine(i - hit - lat, 2000.0, -6.0).powi(2); }
        }
        got / want
    };
    assert!(first_ms(10.0) > 0.95, "{}", first_ms(10.0));
    assert!(first_ms(0.0) < 0.5, "{}", first_ms(0.0));
}

#[test]
fn external_key_filter_and_listen() {
    let run = |set: &[(usize, f64)], hz: f64| {
        let mut e = engine(set);
        let mut out = Default::default();
        for i in 0..48000 { out = e.tick([sine(i, 500.0, -50.0); 2], [sine(i, hz, -6.0); 2]); }
        out.1.gain_db
    };
    let ext = (p::KEY_SOURCE, 1.0);
    assert!(run(&[ext], 60.0).abs() < 0.1);
    assert!(run(&[], 60.0) < -40.0);
    assert!(run(&[ext, (p::KEY_HP, 1000.0)], 60.0) < -40.0);
    assert!(run(&[ext, (p::KEY_LP, 200.0)], 8000.0) < -40.0);
}

#[test]
fn mid_side_and_link() {
    // Side-only gating leaves a mono signal alone even when the gate is shut.
    let mut e = engine(&[(p::CHANNELS, 2.0)]);
    let mut worst = 0.0f32;
    for i in 0..48000 {
        let s = sine(i, 440.0, -12.0);
        worst = worst.max((e.tick([s; 2], [0.0; 2]).0[0] - s).abs());
    }
    assert!(worst < 1e-6);
    // Unlinked, a quiet right channel closes while the left stays open.
    let right = |link: f64| {
        let mut e = engine(&[(p::LINK, link)]);
        (0..96000).map(|i| e.tick([sine(i, 440.0, -10.0), sine(i, 440.0, -60.0)], [0.0; 2]).0[1].abs())
            .skip(90000).fold(0.0, f32::max)
    };
    assert!(right(100.0) > lin(-61.0));
    assert!(right(0.0) < lin(-100.0));
}

#[test]
fn oversampling_reduces_aliasing() {
    // A 15 kHz tone under very fast gain changes folds back; measure energy far from the tone.
    let junk = |os: f64| {
        let mut e = engine(&[(p::OVERSAMPLING, os), (p::ATTACK, 0.01), (p::RELEASE, 1.0), (p::HOLD, 0.0),
            (p::KEY_SOURCE, 1.0), (p::RANGE, 100.0)]);
        let n = 48000;
        let y: Vec<f64> = (0..n * 2).map(|i| {
            let key = if (i / 2000) % 2 == 0 { 0.5 } else { 0.0 };
            e.tick([sine(i, 20000.0, -6.0); 2], [key; 2]).0[0] as f64
        }).skip(n).collect();
        (1000..3000).step_by(20).map(|hz| {
            let (mut re, mut im) = (0.0, 0.0);
            for (i, s) in y.iter().enumerate() {
                let a = i as f64 * hz as f64 / SR * std::f64::consts::TAU;
                re += s * a.cos(); im += s * a.sin();
            }
            (re * re + im * im) / (n * n) as f64
        }).sum::<f64>()
    };
    let (plain, four) = (junk(0.0), junk(2.0));
    println!("in-band junk, 1x {:.1} dB, 4x {:.1} dB", 10.0 * plain.log10(), 10.0 * four.log10());
    assert!(plain > 1e-20, "the gate never moved");
    assert!(four < plain * 0.5);
}

#[test]
fn survives_garbage_and_extremes() {
    for style in 0..6 {
        for ext in [0.0, 1.0] {
            let mut v: Values = std::array::from_fn(|i| DEFS.get(i).map_or(0.0, |d| d.host_max() * ext));
            v[p::STYLE] = style as f64;
            v[p::BYPASS] = 0.0;
            let mut e = Engine::new(Config::from_host_values(44100.0, &v), &v);
            for i in 0..20000 {
                let s = match i % 97 { 0 => f32::NAN, 1 => f32::INFINITY, _ => sine(i, 100.0, 0.0) };
                let y = e.tick([s, -s], [s; 2]).0;
                assert!(y[0].is_finite() && y[1].is_finite());
            }
        }
    }
}
