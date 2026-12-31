//! Offline render: dopewav <gate|eq|comp|smooth|tape|limiter|clip|pop|chain> in.wav out.wav [key.wav] [parameter=value ...]
//! 32-bit float stereo WAV. Names and values are the plugin's: "Release=80 ms" Style=Ducking

use dope::params::defaults;
use dope::plugin::Kind;
use dope::rack::Rack;
use dope::shared::Shared;

fn read(path: &str) -> (u32, Vec<[f32; 2]>) {
    let b = std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
    let (mut i, mut rate) = (12, 0);
    while i + 8 <= b.len() {
        let len = u32_at(i + 4) as usize;
        match &b[i..i + 4] {
            b"fmt " => {
                assert_eq!((&b[i + 8..i + 12], b[i + 22]), (&[3u8, 0, 2, 0][..], 32), "{path}: need 32-bit float stereo");
                rate = u32_at(i + 12);
            }
            b"data" => {
                let s = |c: &[u8]| f32::from_le_bytes(c.try_into().unwrap());
                return (rate, b[i + 8..i + 8 + len].chunks_exact(8).map(|c| [s(&c[..4]), s(&c[4..])]).collect());
            }
            _ => {}
        }
        i += 8 + len + (len & 1);
    }
    panic!("{path}: no audio data");
}

fn main() {
    let (settings, args): (Vec<String>, Vec<String>) = std::env::args().skip(1).partition(|a| a.contains('='));
    let kind = match args[0].as_str() {
        "gate" => Kind::Gate,
        "eq" => Kind::Eq,
        "comp" => Kind::Comp,
        "smooth" => Kind::Smooth,
        "tape" => Kind::Tape,
        "limiter" => Kind::Limiter,
        "clip" => Kind::Clip,
        "pop" => Kind::Pop,
        "chain" => Kind::Chain,
        other => panic!("no plugin called {other}"),
    };
    let (rate, input) = read(&args[1]);
    let key = args.get(3).map(|f| {
        let (r, k) = read(f);
        assert_eq!(r, rate, "key has a different sample rate");
        k
    });
    let defs = kind.defs();
    let mut v = defaults(defs);
    for s in &settings {
        let (name, value) = s.split_once('=').unwrap();
        let i = defs.iter().position(|d| d.name.eq_ignore_ascii_case(name)).unwrap_or_else(|| panic!("no parameter {name}"));
        v[i] = defs[i].parse(value).unwrap_or_else(|| panic!("bad value {s}"));
    }
    let mut rack = match kind.module() {
        Some(m) => Rack::single(m, rate as f64, &v),
        None => Rack::chain(rate as f64, &v),
    };
    let (shared, late) = (Shared::new(defs), rack.latency());
    let mut data = Vec::with_capacity(input.len() * 8);
    for i in 0..input.len() + late {
        let at = |x: &[[f32; 2]]| x.get(i).copied().unwrap_or_default();
        let y = rack.tick(at(&input), key.as_deref().map_or([0.0; 2], at), &shared);
        if i >= late {
            y.iter().for_each(|s| data.extend(s.to_le_bytes()));
        }
    }
    let mut out = Vec::from(*b"RIFF");
    out.extend((data.len() as u32 + 36).to_le_bytes());
    out.extend(b"WAVEfmt \x10\0\0\0\x03\0\x02\0");
    out.extend(rate.to_le_bytes());
    out.extend((rate * 8).to_le_bytes());
    out.extend(b"\x08\0\x20\0data");
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(data);
    std::fs::write(&args[2], out).unwrap();
}
