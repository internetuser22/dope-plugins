//! Parameter table. The host sees continuous parameters as 0..1 (so automation
//! lanes and modulation follow the same curve as the knobs) and choices as integers.

pub const STYLE: usize = 0;
pub const THRESHOLD: usize = 1;
pub const RATIO: usize = 2;
pub const RANGE: usize = 3;
pub const KNEE: usize = 4;
pub const HYSTERESIS: usize = 5;
pub const ATTACK: usize = 6;
pub const HOLD: usize = 7;
pub const RELEASE: usize = 8;
pub const LOOKAHEAD: usize = 9;
pub const LOOKAHEAD_ON: usize = 10;
pub const KEY_SOURCE: usize = 11;
pub const KEY_GAIN: usize = 12;
pub const KEY_HP: usize = 13;
pub const KEY_LP: usize = 14;
pub const KEY_LISTEN: usize = 15;
pub const LINK: usize = 16;
pub const CHANNELS: usize = 17;
pub const INPUT: usize = 18;
pub const OUTPUT: usize = 19;
pub const MIX: usize = 20;
pub const OVERSAMPLING: usize = 21;
pub const BYPASS: usize = 22;
pub const COUNT: usize = 23;

/// The most parameters any plugin has.
pub const MAX: usize = 224;
/// One value per parameter in host units; plugins with fewer parameters leave the rest unused.
pub type Values = [f64; MAX];

pub fn defaults(defs: &[Def]) -> Values {
    std::array::from_fn(|i| defs.get(i).map_or(0.0, |d| d.host_default()))
}

pub const STYLES: &[&str] = &["Classic", "Clean", "Vocal", "Guitar", "Upward", "Ducking"];
pub const ONOFF: &[&str] = &["Off", "On"];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Curve {
    Linear,
    Log,
    /// plain = min + (max-min) * n^k
    Pow(f64),
    Choice(&'static [&'static str]),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Unit {
    Db,
    SignedDb,
    /// 1:n, as for an expander
    Ratio,
    /// n:1, as for a compressor
    CompRatio,
    Ms,
    SignedMs,
    Hz,
    /// Off at the bottom
    HpHz,
    /// Off at the top
    LpHz,
    Percent,
    None,
}

#[derive(Clone, Copy)]
pub struct Def {
    pub name: &'static str,
    pub module: &'static str,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    pub curve: Curve,
    pub unit: Unit,
    /// Changing it changes latency, so it only takes effect on (re)activation.
    pub structural: bool,
}

pub const fn d(
    name: &'static str, module: &'static str, min: f64, max: f64, default: f64, curve: Curve, unit: Unit,
) -> Def {
    Def { name, module, min, max, default, curve, unit, structural: false }
}
pub const fn choice(name: &'static str, module: &'static str, opts: &'static [&'static str], default: f64) -> Def {
    d(name, module, 0.0, (opts.len() - 1) as f64, default, Curve::Choice(opts), Unit::None)
}
pub const fn structural(mut def: Def) -> Def {
    def.structural = true;
    def
}
/// The same parameter under a longer name, for tables built once at run time.
pub fn indexed(def: Def, prefix: &str, module: &str) -> Def {
    let keep = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
    Def { name: keep(format!("{prefix}{}", def.name)), module: keep(module.to_string()), ..def }
}

pub static DEFS: [Def; COUNT] = [
    choice("Style", "Gate", STYLES, 0.0),
    d("Threshold", "Gate", -80.0, 0.0, -30.0, Curve::Linear, Unit::Db),
    d("Ratio", "Gate", 1.0, 100.0, 10.0, Curve::Log, Unit::Ratio),
    d("Range", "Gate", 0.0, 100.0, 80.0, Curve::Linear, Unit::Db),
    d("Knee", "Gate", 0.0, 40.0, 6.0, Curve::Linear, Unit::Db),
    d("Hysteresis", "Gate", 0.0, 24.0, 3.0, Curve::Linear, Unit::Db),
    d("Attack", "Time", 0.01, 250.0, 1.0, Curve::Log, Unit::Ms),
    d("Hold", "Time", 0.0, 1000.0, 20.0, Curve::Pow(3.0), Unit::Ms),
    d("Release", "Time", 1.0, 5000.0, 120.0, Curve::Log, Unit::Ms),
    d("Lookahead", "Time", 0.0, 10.0, 1.0, Curve::Pow(2.0), Unit::Ms),
    structural(choice("Lookahead Enable", "Time", ONOFF, 0.0)),
    choice("Key Source", "Sidechain", &["Internal", "External"], 0.0),
    d("Key Gain", "Sidechain", -36.0, 36.0, 0.0, Curve::Linear, Unit::SignedDb),
    d("Key High-pass", "Sidechain", 20.0, 20000.0, 20.0, Curve::Log, Unit::HpHz),
    d("Key Low-pass", "Sidechain", 20.0, 20000.0, 20000.0, Curve::Log, Unit::LpHz),
    choice("Key Listen", "Sidechain", ONOFF, 0.0),
    d("Stereo Link", "Sidechain", 0.0, 100.0, 100.0, Curve::Linear, Unit::Percent),
    choice("Channels", "Sidechain", &["Stereo", "Mid", "Side"], 0.0),
    d("Input", "Output", -36.0, 36.0, 0.0, Curve::Linear, Unit::SignedDb),
    d("Output", "Output", -36.0, 36.0, 0.0, Curve::Linear, Unit::SignedDb),
    d("Mix", "Output", 0.0, 100.0, 100.0, Curve::Linear, Unit::Percent),
    structural(choice("Oversampling", "Output", &["Off", "2x", "4x"], 0.0)),
    choice("Bypass", "Output", ONOFF, 0.0),
];

impl Def {
    pub fn is_choice(&self) -> bool {
        matches!(self.curve, Curve::Choice(_))
    }
    pub fn host_max(&self) -> f64 {
        if self.is_choice() { self.max } else { 1.0 }
    }
    pub fn host_default(&self) -> f64 {
        self.to_host(self.default)
    }
    /// Clamp to the host range; choices snap to integers and NaN becomes the default.
    pub fn sanitize(&self, host: f64) -> f64 {
        if !host.is_finite() {
            return self.host_default();
        }
        let v = host.clamp(0.0, self.host_max());
        if self.is_choice() { v.round() } else { v }
    }
    pub fn to_plain(&self, host: f64) -> f64 {
        let n = self.sanitize(host);
        match self.curve {
            Curve::Linear => self.min + (self.max - self.min) * n,
            Curve::Log => (self.min * (self.max / self.min).powf(n)).clamp(self.min, self.max),
            Curve::Pow(k) => self.min + (self.max - self.min) * n.powf(k),
            Curve::Choice(_) => n,
        }
    }
    pub fn to_host(&self, plain: f64) -> f64 {
        let p = plain.clamp(self.min, self.max);
        match self.curve {
            Curve::Linear => (p - self.min) / (self.max - self.min),
            Curve::Log => (p / self.min).ln() / (self.max / self.min).ln(),
            Curve::Pow(k) => ((p - self.min) / (self.max - self.min)).powf(1.0 / k),
            Curve::Choice(_) => p.round(),
        }
    }
    pub fn format(&self, host: f64) -> String {
        let v = self.to_plain(host);
        if let Curve::Choice(o) = self.curve {
            return o[(v as usize).min(o.len() - 1)].to_string();
        }
        match self.unit {
            Unit::Db => format!("{:.1} dB", v + 0.0),
            Unit::SignedDb if v.abs() < 0.05 => "0.0 dB".into(),
            Unit::SignedDb => format!("{v:+.1} dB"),
            Unit::Ratio if v < 10.0 => format!("1:{v:.2}"),
            Unit::Ratio => format!("1:{v:.0}"),
            Unit::CompRatio if v < 10.0 => format!("{v:.2}:1"),
            Unit::CompRatio => format!("{v:.0}:1"),
            Unit::Ms if v < 1.0 => format!("{v:.2} ms"),
            Unit::Ms if v < 100.0 => format!("{v:.1} ms"),
            Unit::Ms if v < 999.5 => format!("{v:.0} ms"),
            Unit::Ms => format!("{:.2} s", v / 1000.0),
            Unit::SignedMs if v.abs() < 0.005 => "0.00 ms".into(),
            Unit::SignedMs => format!("{v:+.2} ms"),
            Unit::HpHz if v <= self.min * 1.001 => "Off".into(),
            Unit::LpHz if v >= self.max * 0.999 => "Off".into(),
            Unit::Hz | Unit::HpHz | Unit::LpHz if v < 999.5 => format!("{v:.0} Hz"),
            Unit::Hz | Unit::HpHz | Unit::LpHz => format!("{:.2} kHz", v / 1000.0),
            Unit::Percent => format!("{v:.0} %"),
            Unit::None => format!("{v:.2}"),
        }
    }
    pub fn parse(&self, text: &str) -> Option<f64> {
        let t = text.trim().to_lowercase().replace(',', ".");
        if let Curve::Choice(o) = self.curve {
            if let Some(i) = o.iter().position(|s| s.to_lowercase() == t) {
                return Some(i as f64);
            }
        }
        if t == "off" {
            match self.unit {
                Unit::HpHz => return Some(0.0),
                Unit::LpHz => return Some(1.0),
                _ => {}
            }
        }
        let t = if self.unit == Unit::Ratio { t.rsplit(':').next()?.trim() } else { t.as_str() };
        let end = t
            .find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+')))
            .unwrap_or(t.len());
        let mut v: f64 = t[..end].parse().ok()?;
        let suffix = t[end..].trim();
        match self.unit {
            Unit::Ms if suffix.starts_with('s') => v *= 1000.0,
            Unit::Hz | Unit::HpHz | Unit::LpHz if suffix.starts_with('k') => v *= 1000.0,
            // Below anything there is, "2.5" can only mean kHz.
            Unit::Hz | Unit::HpHz | Unit::LpHz if suffix.is_empty() && v > 0.0 && v < self.min && v * 1000.0 <= self.max => {
                v *= 1000.0
            }
            _ => {}
        }
        Some(self.to_host(v))
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn typed_values() {
        let plain = |i: usize, t: &str| super::DEFS[i].parse(t).map(|h| (super::DEFS[i].to_plain(h) * 100.0).round() / 100.0);
        for (i, text, value) in [
            (1, "-18", Some(-18.0)), (1, " -18,5 db", Some(-18.5)), (1, "-500", Some(-80.0)), (1, "loud", None), (1, "", None),
            (1, "-", None), (2, "4", Some(4.0)), (2, "1:4", Some(4.0)), (8, "1.5s", Some(1500.0)), (8, "80", Some(80.0)),
            (13, "2.5k", Some(2500.0)), (13, "2.5", Some(2500.0)), (13, "80", Some(80.0)), (13, "off", Some(20.0)), (20, "50 %", Some(50.0)),
        ] {
            assert_eq!(plain(i, text), value, "{i} {text}");
        }
    }

    #[test]
    fn defaults_and_text_round_trip() {
        for def in crate::plugin::KINDS.iter().flat_map(|k| k.defs()) {
            assert!((def.to_plain(def.host_default()) - def.default).abs() < 1e-9, "{}", def.name);
            for i in 0..=50 {
                let h = def.sanitize(def.host_max() * i as f64 / 50.0);
                let text = def.format(h);
                let back = def.parse(&text).unwrap_or_else(|| panic!("{}: {text}", def.name));
                assert_eq!(def.format(back), text, "{}", def.name);
            }
            assert_eq!(def.sanitize(f64::NAN), def.host_default());
        }
    }
}
