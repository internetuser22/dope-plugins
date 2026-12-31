use dope::align::{self, analyse, Aligner, DEFS};
use dope::params::defaults;
use dope::shared::{Edit, Shared};
use std::sync::Arc;

const SR: f64 = 48000.0;

/// Kick and snare hits with a little noise, band-limited enough to be delayed by interpolation.
fn drums(n: usize) -> Vec<f64> {
    let (mut seed, mut lp) = (7u32, 0.0);
    (0..n).map(|i| {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        lp += (seed as f64 / u32::MAX as f64 * 2.0 - 1.0 - lp) * 0.35;
        let t = (i % 19200) as f64 / SR;
        let snare = i / 19200 % 2 == 1;
        let tone = if snare { 190.0 } else { 55.0 };
        let body = (t * tone * 6.2831853 + 5.0 * (-t * 60.0).exp()).sin() * (-t * 16.0).exp() * 0.6;
        body + lp * (0.004 + if snare { (-t * 25.0).exp() } else { 0.08 * (-t * 200.0).exp() })
    }).collect()
}
/// `x` read `delay` samples late (or early, if negative).
fn shifted(x: &[f64], delay: f64) -> Vec<f64> {
    (0..x.len()).map(|n| {
        let at = n as f64 - delay;
        let base = at.floor() as i64;
        (-24..=24).map(|k| {
            let u = at - (base + k) as f64;
            let w = if u.abs() < 1e-9 { 1.0 } else { (u * 3.14159265).sin() / (u * 3.14159265) * (0.5 + 0.5 * (u * 3.14159265 / 25.0).cos()) };
            x.get((base + k) as usize).copied().unwrap_or(0.0) * w
        }).sum()
    }).collect()
}
fn allpass(x: &[f64], hz: f64) -> Vec<f64> {
    let t = (3.14159265 * hz / SR).tan();
    let c = (t - 1.0) / (t + 1.0);
    let (mut x1, mut y1) = (0.0, 0.0);
    x.iter().map(|&v| { let y = c * v + x1 - c * y1; x1 = v; y1 = y; y }).collect()
}
fn frames(track: &[f64], reference: &[f64]) -> Vec<[f32; 2]> {
    track.iter().zip(reference).map(|(&a, &b)| [a as f32, b as f32]).collect()
}

#[test]
fn finds_known_delay_and_polarity() {
    let dry = drums(192000);
    for ms in [-7.3, -1.25, 0.0, 0.4, 2.0, 9.1] {
        for flip in [false, true] {
            // The reference hears the hit `ms` later, as an overhead does.
            let mut far = shifted(&dry, ms * SR / 1000.0);
            if flip { far.iter_mut().for_each(|v| *v = -*v) }
            let m = analyse(&frames(&dry, &far), SR).unwrap();
            assert!((m.delay_ms - ms).abs() < 0.01 && m.flip == flip, "{ms} {flip}: {m:?}");
            // Large shifts cut off part of the first hit, so a perfect 1.0 is not possible.
            assert!(m.after > 0.95 && m.rotate_hz.is_none(), "{m:?}");
        }
    }
}

#[test]
fn finds_rotation() {
    let dry = drums(192000);
    let turned = shifted(&allpass(&dry, 150.0), 1.5 * SR / 1000.0);
    let m = analyse(&frames(&dry, &turned), SR).unwrap();
    assert!((m.rotate_hz.unwrap() / 150.0 - 1.0).abs() < 0.15 && (m.delay_ms - 1.5).abs() < 0.1, "{m:?}");
    assert!(m.after > 0.98);
}

#[test]
fn unrelated_or_silent_material_scores_low() {
    let a = drums(192000);
    let mut seed = 99u32;
    let b: Vec<f64> = a.iter().map(|_| { seed = seed.wrapping_mul(22695477).wrapping_add(1); seed as f64 / u32::MAX as f64 - 0.5 }).collect();
    assert!(analyse(&frames(&a, &b), SR).unwrap().after < 0.15);
    assert!(analyse(&vec![[0.0; 2]; 192000], SR).is_none());
    assert!(analyse(&[], SR).is_none());
}

#[test]
fn neutral_is_a_pure_delay() {
    let shared = Arc::new(Shared::new(&DEFS));
    let mut al = Aligner::new(SR, shared, &defaults(&DEFS));
    let lat = align::latency(SR);
    let x = drums(20000);
    for i in 0..x.len() {
        let y = al.tick([x[i] as f32; 2], [0.0; 2])[0];
        if i >= lat { assert_eq!(y, x[i - lat] as f32); }
    }
}

/// The whole loop: listen, set the controls, and check the processed audio really lines up.
#[test]
fn learn_aligns_the_output() {
    for sr in [44100.0, 96000.0] {
        let shared = Arc::new(Shared::new(&DEFS));
        let dry = drums((sr * 9.0) as usize);
        let far: Vec<f64> = shifted(&allpass(&dry, 400.0), 131.37).iter().map(|v| -v * 0.4).collect();
        let mut v = defaults(&DEFS);
        v[align::LEARN] = 1.0;
        shared.set(align::LEARN, 1.0);
        let mut al = Aligner::new(sr, shared.clone(), &v);
        let capture = al.capture.clone();
        let mut done_at = None;
        let (mut e_err, mut e_ref) = (0.0, 0.0);
        let lat = align::latency(sr);
        let mut t = std::time::Duration::ZERO;
        for i in 0..dry.len() {
            let y = al.tick([dry[i] as f32; 2], [far[i] as f32; 2])[0] as f64;
            if capture.ready() {
                let s = std::time::Instant::now();
                assert!(capture.finish(&shared));
                t = s.elapsed();
                al.set_params(&shared.all());
                done_at = Some(i);
            }
            if done_at.is_some_and(|d| i > d + sr as usize) {
                let want = far[i - lat] / 0.4;
                e_err += (y - want).powi(2);
                e_ref += want * want;
            }
        }
        let error_db = 10.0 * (e_err / e_ref).log10();
        println!("{sr} Hz: delay {:.3} ms, flip {}, rotate {:.0} Hz, residual {error_db:.1} dB, analysis {t:?}",
            shared.plain(align::DELAY), shared.plain(align::POLARITY), shared.plain(align::ROTATE));
        assert!(done_at.is_some() && error_db < -20.0);
        assert_eq!(shared.get(align::LEARN), 0.0);
        let mut edits = vec![];
        while let Some(e) = shared.edits.pop() { edits.push(e); }
        assert_eq!(edits.iter().filter(|e| matches!(e, Edit::Begin(_))).count(), 4);
    }
}
