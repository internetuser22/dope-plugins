//! Presets: one small text file each, with settings by name, so that they survive new versions and
//! can be read, shared and backed up. Monitoring switches such as Bypass and Delta are left out.

use crate::params::{Curve, Def, Values};
use crate::shared::Shared;
use std::io::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

const FIRST_LINE: &str = "Dope preset 1";
const EXTENSION: &str = "dopepreset";
pub const DEFAULT: &str = "Default";
pub const LONGEST: usize = 40;

/// The presets of one plugin.
pub struct Store {
    pub folder: PathBuf,
    plugin: &'static str,
    defs: &'static [Def],
}

/// Whether a preset holds this parameter.
fn kept(def: &Def) -> bool {
    let n = def.name;
    !matches!(n, "Bypass" | "Learn" | "Hear Sum") && !["Delta", "Key Listen", "Hear Removed"].iter().any(|e| n.ends_with(e))
}

/// Exact enough, without the noise of the last binary digits.
fn number(v: f64) -> String {
    let s = format!("{v:.9}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

/// The name as it can be a file's, or None if nothing is left of it.
pub fn tidy(name: &str) -> Option<String> {
    let s: String = name.chars().filter(|c| !c.is_control() && !"/\\:*?\"<>|".contains(*c)).take(LONGEST).collect();
    let s = s.trim().trim_start_matches('.').trim_end_matches('.').trim();
    // Windows takes these for devices, whatever comes after a dot.
    let stem = s.split('.').next().unwrap_or(s).trim_end().to_ascii_uppercase();
    let port = |p: &str| stem.strip_prefix(p).is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit());
    let device = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) || port("COM") || port("LPT");
    (!s.is_empty() && !device && !s.eq_ignore_ascii_case(DEFAULT)).then(|| s.to_string())
}

impl Store {
    pub fn new(plugin: &'static str, defs: &'static [Def]) -> Option<Self> {
        let set = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
        if cfg!(windows) {
            return Some(Self::at(&set("APPDATA")?.join("Dope").join("Presets"), plugin, defs));
        }
        if cfg!(target_os = "macos") {
            return Some(Self::at(&set("HOME")?.join("Library/Application Support/Dope/Presets"), plugin, defs));
        }
        let data = set("XDG_DATA_HOME").or_else(|| Some(set("HOME")?.join(".local/share")))?;
        Some(Self::at(&data.join("dope/presets"), plugin, defs))
    }
    pub fn at(root: &Path, plugin: &'static str, defs: &'static [Def]) -> Self {
        Self { folder: root.join(plugin), plugin, defs }
    }
    fn path(&self, name: &str) -> PathBuf {
        self.folder.join(format!("{name}.{EXTENSION}"))
    }
    /// Saved presets by name; Default is not among them.
    pub fn list(&self) -> Vec<String> {
        let files = std::fs::read_dir(&self.folder).into_iter().flatten().flatten();
        let mut names: Vec<String> = files
            .map(|f| f.path())
            .filter(|p| p.extension().is_some_and(|e| e == EXTENSION))
            .filter_map(|p| Some(p.file_stem()?.to_str()?.to_string()))
            .collect();
        names.sort_by_key(|n| (n.to_lowercase(), n.clone()));
        names
    }
    pub fn exists(&self, name: &str) -> bool {
        self.path(name).exists()
    }
    pub fn write(&self, values: &Values) -> String {
        let mut text = format!("{FIRST_LINE}\nPlugin = {}\n", self.plugin);
        for (def, v) in self.defs.iter().zip(values).filter(|(d, _)| kept(d)) {
            let value = if def.is_choice() { def.format(*v) } else { number(def.to_plain(*v)) };
            text += &format!("{} = {value}\n", def.name);
        }
        text
    }
    /// Unknown settings are skipped and missing ones take their default. Monitoring keeps `now`.
    pub fn read(&self, text: &str, now: &Values) -> std::result::Result<Values, String> {
        let mut lines = text.lines().map(str::trim);
        if lines.next() != Some(FIRST_LINE) {
            return Err("Not a Dope preset".into());
        }
        let mut values = self.default(now);
        for (name, value) in lines.filter_map(|l| l.split_once(" = ")) {
            if name == "Plugin" {
                if value != self.plugin {
                    return Err(format!("This preset is for {value}"));
                }
                continue;
            }
            let Some(i) = self.defs.iter().position(|d| kept(d) && d.name == name) else { continue };
            let def = &self.defs[i];
            // What the equaliser called these in 0.4.0
            let value = match value {
                "Low Cut" => "High Pass",
                "High Cut" => "Low Pass",
                v => v,
            };
            let host = match def.curve {
                Curve::Choice(options) => options.iter().position(|o| *o == value).map(|k| k as f64),
                _ => value.parse::<f64>().ok().filter(|v| v.is_finite()).map(|v| def.to_host(v)),
            };
            if let Some(v) = host {
                values[i] = def.sanitize(v);
            }
        }
        Ok(values)
    }
    fn default(&self, now: &Values) -> Values {
        std::array::from_fn(|i| match self.defs.get(i) {
            Some(d) if kept(d) => d.host_default(),
            _ => now[i],
        })
    }
    pub fn load(&self, name: &str, now: &Values) -> std::result::Result<Values, String> {
        if name == DEFAULT {
            return Ok(self.default(now));
        }
        let path = self.path(name);
        // Presets are a few kilobytes; anything much larger is something else.
        if std::fs::metadata(&path).map_err(|e| e.to_string())?.len() > 1 << 20 {
            return Err("Not a Dope preset".into());
        }
        self.read(&std::fs::read_to_string(path).map_err(|_| "Cannot read this preset".to_string())?, now)
    }
    pub fn save(&self, name: &str, values: &Values) -> Result<()> {
        let name = tidy(name).ok_or_else(|| Error::new(ErrorKind::InvalidInput, "This name cannot be used"))?;
        std::fs::create_dir_all(&self.folder)?;
        // In two steps, so that a full disk cannot ruin the preset being replaced.
        let part = self.folder.join(format!(".{name}.{}", std::process::id()));
        let done = std::fs::write(&part, self.write(values)).and_then(|()| std::fs::rename(&part, self.path(&name)));
        if done.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        done
    }
    pub fn delete(&self, name: &str) -> Result<()> {
        std::fs::remove_file(self.path(name))
    }
    pub fn same(&self, a: &Values, b: &Values) -> bool {
        self.defs.iter().zip(a.iter().zip(b)).all(|(d, (a, b))| !kept(d) || (a - b).abs() < 1e-6)
    }
    /// The preset these settings are, if any.
    pub fn recognise(&self, values: &Values) -> Option<String> {
        std::iter::once(DEFAULT.to_string())
            .chain(self.list())
            .find(|n| self.load(n, values).is_ok_and(|v| self.same(&v, values)))
    }
}

/// Make these the plugin's settings. The plugin then tells its host.
pub fn apply(shared: &Shared, values: &Values) {
    for (i, v) in values.iter().enumerate().take(shared.defs.len()) {
        if *v != shared.get(i) {
            shared.set(i, *v);
        }
    }
    shared.preset_loaded.store(true, Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::defaults;
    use crate::plugin::KINDS;

    #[test]
    fn presets_round_trip() {
        let root = std::env::temp_dir().join(format!("dope-presets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (k, kind) in KINDS.into_iter().enumerate() {
            let defs = kind.defs();
            let store = Store::at(&root, kind.name(), defs);
            assert!(store.list().is_empty());
            // Something other than the default everywhere
            let set: Values = std::array::from_fn(|i| defs.get(i).map_or(0.0, |d| {
                if d.is_choice() { ((d.default as usize + 1) % (d.max as usize + 1)) as f64 } else { (i * 37 + k) as f64 % 101.0 / 101.0 }
            }));
            store.save(" My/ kick: 1. ", &set).unwrap();
            assert_eq!(store.list(), ["My kick 1"]);
            let now = defaults(defs);
            let got = store.load("My kick 1", &now).unwrap();
            for (i, d) in defs.iter().enumerate() {
                let want = if kept(d) { set[i] } else { now[i] };
                assert!((got[i] - want).abs() < 1e-8, "{} {}: {} for {want}", kind.name(), d.name, got[i]);
            }
            assert_eq!(store.recognise(&now).as_deref(), Some(DEFAULT));
            assert_eq!(store.recognise(&got).as_deref(), Some("My kick 1"));
            assert!(store.same(&store.load(DEFAULT, &set).unwrap(), &now));
            let left_out: Vec<_> = defs.iter().filter(|d| !kept(d)).map(|d| d.name).collect();
            println!("{} leaves out {left_out:?}", kind.name());
            assert!(left_out.contains(&"Bypass"));

            // Older, newer and damaged files
            let text = format!("{FIRST_LINE}\nPlugin = {}\nFrom the future = 3\n{} = nonsense\n", kind.name(), defs[0].name);
            assert!(store.same(&store.read(&text, &now).unwrap(), &now));
            assert!(store.read("hello", &now).is_err() && store.read("", &now).is_err());
            assert!(store.read(&format!("{FIRST_LINE}\nPlugin = Dope Else\n"), &now).is_err());
            store.delete("My kick 1").unwrap();
            assert!(store.list().is_empty());
        }
        let eq = Store::at(&root, "Dope EQ", crate::plugin::Kind::Eq.defs());
        for (old, new, shape) in [("Low Cut", "High Pass", 3.0), ("High Cut", "Low Pass", 4.0)] {
            for name in [old, new] {
                let text = format!("{FIRST_LINE}\nPlugin = Dope EQ\nBand 1 Shape = {name}\n");
                assert_eq!(eq.read(&text, &defaults(eq.defs)).unwrap()[crate::eq::SHAPE], shape);
            }
        }
        for bad in ["", "  ", "..", "/", "default", "\u{7}"] {
            assert!(tidy(bad).is_none(), "{bad:?}");
        }
        assert_eq!(tidy("../../etc/x").as_deref(), Some("etcx"));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
