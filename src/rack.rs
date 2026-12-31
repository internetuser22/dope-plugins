//! Runs one module as a plugin of its own, or several in a row as Dope Chain.

use crate::clip::{self, Clip};
use crate::comp::{self, Comp};
use crate::dsp::{db, lin, pole, Config, Delay, Engine, Smooth, Telemetry};
use crate::eq::{self, Eq};
use crate::limiter::{self, Limiter};
use crate::params::{self as p, choice, d, indexed, Curve, Def, Unit as Shown, Values, MAX, ONOFF};
use crate::pop::{self, Pop};
use crate::shared::{Column, Shared, COLUMNS_PER_SECOND};
use crate::smooth::{self, Smoother};
use crate::tape::{self, Tape};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::OnceLock;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Module {
    Gate,
    Eq,
    Comp,
    Smooth,
    Tape,
    Limiter,
    Clip,
    Pop,
}
pub const SLOTS: usize = 8;
/// The chain's modules. Saved projects count on this order: add new ones at the end.
pub const MODULES: [Module; SLOTS] = [
    Module::Gate, Module::Eq, Module::Comp, Module::Smooth, Module::Tape, Module::Limiter, Module::Clip, Module::Pop,
];

impl Module {
    pub fn defs(self) -> &'static [Def] {
        match self {
            Module::Gate => &p::DEFS,
            Module::Eq => eq::defs(),
            Module::Comp => &comp::DEFS,
            Module::Smooth => &smooth::DEFS,
            Module::Tape => &tape::DEFS,
            Module::Limiter => &limiter::DEFS,
            Module::Clip => &clip::DEFS,
            Module::Pop => &pop::DEFS,
        }
    }
    /// Parameters that came later. They follow the others, and in the chain they follow all modules,
    /// so that what projects have saved keeps its place.
    fn extras(self) -> Vec<Def> {
        match self {
            Module::Smooth => vec![], // has always had a Delta
            Module::Eq => [eq::times(), vec![choice("Delta", "Output", ONOFF, 0.0)]].concat(),
            Module::Tape => vec![choice("Delta", "Output", ONOFF, 0.0), choice("Mode", "Tape", tape::MODES, 0.0)],
            Module::Limiter => {
                let mode = p::structural(choice("Mode", "Limiter", limiter::MODES, 0.0));
                vec![choice("Delta", "Output", ONOFF, 0.0), mode]
            }
            _ => vec![choice("Delta", "Output", ONOFF, 0.0)],
        }
    }
    /// Everything the module has; as a plugin of its own, this is its parameter list.
    pub fn all_defs(self) -> &'static [Def] {
        static ALL: OnceLock<[Vec<Def>; SLOTS]> = OnceLock::new();
        let i = MODULES.iter().position(|m| *m == self).unwrap();
        &ALL.get_or_init(|| MODULES.map(|m| [m.defs(), &m.extras()].concat()))[i]
    }
    /// Plays only what the module changes.
    pub fn delta(self) -> Option<usize> {
        self.all_defs().iter().position(|d| d.name == "Delta")
    }
    fn slot(self) -> usize {
        MODULES.iter().position(|m| *m == self).unwrap()
    }
    /// Where one of its parameters is in the chain.
    pub fn chain_index(self, i: usize) -> usize {
        layout().places[self.slot()][i]
    }
    fn from_chain(self, v: &Values) -> Values {
        let n = self.all_defs().len();
        let mut own: Values = std::array::from_fn(|i| if i < n { v[self.chain_index(i)] } else { 0.0 });
        // The chain's Delta takes the place of the modules' own. Both at once would leave the input
        // missing from what never contained it, which sounds like the input itself.
        if v[chain_delta()] > 0.5 && v[CHAIN_BYPASS] < 0.5 {
            own[if self == Module::Smooth { smooth::DELTA } else { self.delta().unwrap() }] = 0.0;
        }
        own
    }
    pub fn bypass(self) -> usize {
        match self {
            Module::Gate => p::BYPASS,
            Module::Eq => eq::BYPASS,
            Module::Comp => comp::BYPASS,
            Module::Smooth => smooth::BYPASS,
            Module::Tape => tape::BYPASS,
            Module::Limiter => limiter::BYPASS,
            Module::Clip => clip::BYPASS,
            Module::Pop => pop::BYPASS,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Module::Gate => "Gate",
            Module::Eq => "EQ",
            Module::Comp => "Comp",
            Module::Smooth => "Smooth",
            Module::Tape => "Tape",
            Module::Limiter => "Limiter",
            Module::Clip => "Clip",
            Module::Pop => "Pop",
        }
    }
    /// Whether the chain leaves it out while it is off, because it would add latency.
    fn optional(self) -> bool {
        matches!(self, Module::Smooth | Module::Tape | Module::Limiter | Module::Clip | Module::Pop)
    }
    /// The module's first parameter in the chain. The rest of `defs` follows it.
    pub fn chain_base(self) -> usize {
        self.chain_index(0)
    }
}

// The chain's own parameters come first.
pub const ORDER: usize = 0;
pub const CHAIN_OUTPUT: usize = 1;
pub const CHAIN_BYPASS: usize = 2;
const MODULES_AT: usize = 3;
/// Places in `MODULES`
const SMOOTH: usize = 3;
const POP: usize = 7;

/// Which parameter is where in the chain. New ones always go at the end, whatever they belong to, so
/// that what projects have saved keeps its meaning.
struct Layout {
    /// Module and parameter, or the chain's Delta, from `MODULES_AT` on.
    list: Vec<Option<(Module, usize)>>,
    places: [Vec<usize>; SLOTS],
    delta: usize,
}
fn layout() -> &'static Layout {
    static LAYOUT: OnceLock<Layout> = OnceLock::new();
    LAYOUT.get_or_init(|| {
        let first = |m: Module| 0..m.defs().len();
        // Up to and including its Delta
        let second = |m: Module| m.defs().len()..m.delta().map_or(0, |d| d + 1).max(m.defs().len());
        let some = |m: Module, range: std::ops::Range<usize>| range.map(move |i| Some((m, i)));
        let (old, new) = MODULES.split_at(6);
        let mut list: Vec<Option<(Module, usize)>> = old.iter().flat_map(|&m| some(m, first(m))).collect();
        list.extend(old.iter().flat_map(|&m| some(m, second(m))));
        list.push(None);
        list.extend(old.iter().flat_map(|&m| some(m, second(m).end..m.all_defs().len()))); // 0.5.0
        list.extend(new.iter().flat_map(|&m| some(m, 0..m.all_defs().len())));
        let place = |what: Option<(Module, usize)>| MODULES_AT + list.iter().position(|l| *l == what).unwrap();
        let places = MODULES.map(|m| (0..m.all_defs().len()).map(|i| place(Some((m, i)))).collect());
        Layout { delta: place(None), places, list }
    })
}
pub fn chain_delta() -> usize {
    layout().delta
}

/// Whether Pop and Smooth are neighbours in the chain and both take their time, so that one delay can
/// serve them both.
pub fn shares_delay(defs: &'static [Def], v: &Values) -> bool {
    let set = |m: Module, i: usize| v[m.chain_index(i)] > 0.5;
    if !std::ptr::eq(defs, chain_defs())
        || [(Module::Pop, pop::BYPASS), (Module::Pop, pop::REALTIME), (Module::Smooth, smooth::BYPASS), (Module::Smooth, smooth::REALTIME)]
            .iter()
            .any(|&(m, i)| set(m, i))
    {
        return false;
    }
    // Modules left out do not stand between them.
    let there: Vec<Module> = order(v[ORDER]).iter().map(|&m| MODULES[m]).filter(|m| !m.optional() || !set(*m, m.bypass())).collect();
    let place = |m: Module| there.iter().position(|t| *t == m).unwrap();
    place(Module::Pop).abs_diff(place(Module::Smooth)) == 1
}

/// Gate > Pop > Smooth > EQ > Comp > Tape > Limiter > Clip: pops, hiss and harshness go before the EQ and compressor can bring them up.
pub const DEFAULT_ORDER: usize = 4;

/// All orders of the modules; the position in this list is the Order parameter. Those from before there
/// were more modules come first, with the newer ones where they usually go.
pub fn orders() -> &'static [[usize; SLOTS]] {
    static ORDERS: OnceLock<Vec<[usize; SLOTS]>> = OnceLock::new();
    ORDERS.get_or_init(|| {
        let all = |n: usize| {
            let mut all: Vec<Vec<usize>> = vec![vec![]];
            for _ in 0..n {
                let longer = |o: &Vec<usize>| {
                    let o = o.clone();
                    (0..n).filter(|m| !o.contains(m)).map(|m| [&o[..], &[m]].concat()).collect::<Vec<_>>()
                };
                all = all.iter().flat_map(longer).collect();
            }
            all
        };
        let mut old = all(POP);
        old.sort_by_key(|o| if o[4..] == [4, 5, 6] { 0 } else { 1 + (o[6] != 6) as u8 });
        // The plosive filter goes right behind the gate.
        let gate = |o: &[usize]| o.iter().position(|m| *m == 0).unwrap();
        old.iter_mut().for_each(|o| o.insert(gate(o) + 1, POP));
        let rest = all(SLOTS).into_iter().filter(|o| o.get(gate(o) + 1) != Some(&POP));
        old.into_iter().chain(rest).map(|o| std::array::from_fn(|i| o[i])).collect()
    })
}
/// The order a parameter value stands for.
pub fn order(value: f64) -> [usize; SLOTS] {
    orders()[(value as usize).min(orders().len() - 1)]
}

pub fn chain_defs() -> &'static [Def] {
    static DEFS: OnceLock<Vec<Def>> = OnceLock::new();
    DEFS.get_or_init(|| {
        let names: Vec<&'static str> = orders()
            .iter()
            .map(|o| &*Box::leak(o.map(|m| MODULES[m].name()).join(" > ").into_boxed_str()))
            .collect();
        let mut defs = vec![
            choice("Order", "Chain", Box::leak(names.into_boxed_slice()), DEFAULT_ORDER as f64),
            d("Output", "Chain", -24.0, 24.0, 0.0, Curve::Linear, Shown::SignedDb),
            choice("Bypass", "Chain", ONOFF, 0.0),
        ];
        for place in &layout().list {
            let Some((m, i)) = *place else {
                defs.push(choice("Delta", "Chain", ONOFF, 0.0));
                continue;
            };
            let own = m.all_defs()[i];
            let mut def = indexed(own, &format!("{} ", m.name()), &format!("{}/{}", m.name(), own.module));
            if i == m.bypass() {
                // Start with the everyday pair; the others wait to be switched on.
                def.default = !matches!(m, Module::Eq | Module::Comp) as u8 as f64;
                def.structural = m.optional();
            }
            defs.push(def);
        }
        assert!(defs.len() <= MAX);
        defs
    })
}

#[allow(clippy::large_enum_variant)] // few, long-lived
enum Unit {
    Gate(Engine),
    Eq(Eq),
    Comp(Comp),
    Smooth(Smoother),
    Tape(Tape),
    Limiter(Limiter),
    Clip(Clip),
    Pop(Pop),
}

struct Slot {
    module: Module,
    unit: Unit,
    latency: usize,
    dry: Delay,
    delta: Smooth,
    glide: f32,
    off: bool,
    /// Holds the sidechain back by as much as the modules before this one.
    key_delay: Delay,
    behind: usize,
    peak: f32,
    /// Pop only: does its work together with Smooth
    shares: bool,
}

impl Slot {
    fn new(module: Module, fs: f64, v: &Values) -> Self {
        let (unit, latency) = match module {
            Module::Gate => {
                let cfg = Config::from_host_values(fs, v);
                (Unit::Gate(Engine::new(cfg, v)), cfg.latency() as usize)
            }
            Module::Eq => (Unit::Eq(Eq::new(fs, v)), 0),
            Module::Comp => {
                let c = Comp::new(fs, v);
                let latency = c.latency();
                (Unit::Comp(c), latency)
            }
            Module::Smooth => {
                let s = Smoother::new(fs, v);
                let latency = s.latency();
                (Unit::Smooth(s), latency)
            }
            Module::Tape => {
                let t = Tape::new(fs, v);
                let latency = t.latency();
                (Unit::Tape(t), latency)
            }
            Module::Limiter => {
                let l = Limiter::new(fs, v);
                let latency = l.latency();
                (Unit::Limiter(l), latency)
            }
            Module::Clip => {
                let c = Clip::new(fs, v);
                let latency = c.latency();
                (Unit::Clip(c), latency)
            }
            Module::Pop => {
                let p = Pop::new(fs, v);
                let latency = p.latency();
                (Unit::Pop(p), latency)
            }
        };
        let mut slot = Self {
            module,
            unit,
            latency,
            dry: Delay::new(latency),
            delta: Smooth::at(0.0),
            glide: pole(8.0, fs),
            off: false,
            key_delay: Delay::new(0),
            behind: 0,
            peak: 0.0,
            shares: false,
        };
        slot.hear_delta(v);
        slot.delta.now = slot.delta.target;
        slot
    }
    fn hear_delta(&mut self, v: &Values) {
        let on = self.module.delta().is_some_and(|i| v[i] > 0.5) && v[self.module.bypass()] < 0.5;
        self.off = v[self.module.bypass()] > 0.5;
        self.delta.target = on as u8 as f32;
    }
    /// What the module's own volume controls do to a sound it otherwise leaves alone.
    fn gain(&self) -> f32 {
        match &self.unit {
            Unit::Gate(u) => u.gain(),
            Unit::Eq(u) => u.gain(),
            Unit::Comp(u) => u.gain(),
            Unit::Smooth(u) => u.gain(),
            Unit::Tape(u) => u.gain(),
            Unit::Limiter(u) => u.gain(),
            Unit::Clip(u) => u.gain(),
            Unit::Pop(u) => u.gain(),
        }
    }
    fn set_params(&mut self, v: &Values) {
        self.hear_delta(v);
        match &mut self.unit {
            Unit::Gate(u) => u.set_params(v),
            Unit::Eq(u) => u.set_params(v),
            Unit::Comp(u) => u.set_params(v),
            Unit::Smooth(u) => u.set_params(v),
            Unit::Tape(u) => u.set_params(v),
            Unit::Limiter(u) => u.set_params(v),
            Unit::Clip(u) => u.set_params(v),
            Unit::Pop(u) => u.set_params(v),
        }
    }
    fn reset(&mut self) {
        match &mut self.unit {
            Unit::Gate(u) => u.reset(),
            Unit::Eq(u) => u.reset(),
            Unit::Comp(u) => u.reset(),
            Unit::Smooth(u) => u.reset(),
            Unit::Tape(u) => u.reset(),
            Unit::Limiter(u) => u.reset(),
            Unit::Clip(u) => u.reset(),
            Unit::Pop(u) => u.reset(),
        }
        self.key_delay.clear();
        self.dry.clear();
        self.delta.now = self.delta.target;
    }
    fn tick(&mut self, x: [f32; 2], key: [f32; 2]) -> ([f32; 2], Telemetry) {
        let key = if self.behind > 0 { self.key_delay.run(key, self.behind) } else { key };
        let (mut y, t) = match &mut self.unit {
            Unit::Gate(u) => u.tick(x, key),
            Unit::Eq(u) => u.tick(x),
            Unit::Comp(u) => u.tick(x, key),
            Unit::Smooth(u) => u.tick(x),
            Unit::Tape(u) => u.tick(x),
            Unit::Limiter(u) => u.tick(x, key),
            Unit::Clip(u) => u.tick(x),
            Unit::Pop(u) if self.shares => u.duck(x),
            Unit::Pop(u) => u.tick(x),
        };
        let dry = self.dry.run(x, self.latency);
        let d = self.delta.next(self.glide);
        if d > 0.0 {
            let gain = self.gain();
            (0..2).for_each(|c| y[c] -= dry[c] * gain * d);
        }
        (y, t)
    }
    /// The same, counting a bypassed module as doing nothing.
    fn level(&self) -> f32 {
        if self.off { 1.0 } else { self.gain() }
    }
    /// Details only this module's panel shows.
    fn report(&mut self, shared: &Shared) {
        match &mut self.unit {
            Unit::Eq(u) => (0..eq::BANDS).for_each(|b| shared.curve[b].store(u.moved(b).to_bits(), Relaxed)),
            Unit::Smooth(u) => {
                (0..smooth::POINTS).for_each(|i| shared.curve[i].store(u.curve(i).to_bits(), Relaxed))
            }
            Unit::Pop(u) => {
                shared.curve.iter().zip(u.state()).for_each(|(c, v)| c.store(v.to_bits(), Relaxed));
            }
            Unit::Limiter(u) => shared.curve[0].store(u.caught().to_bits(), Relaxed),
            Unit::Clip(u) => {
                if shared.reset_peaks.swap(false, Relaxed) {
                    (u.meter.now, u.meter.most) = ([0.0; 2], [0.0; 2]);
                }
                shared.curve[0].store(u.trimmed().to_bits(), Relaxed);
                let levels = u.meter.now.into_iter().chain(u.meter.most);
                shared.peaks.iter().zip(levels).for_each(|(p, v)| p.store(db(v).to_bits(), Relaxed));
            }
            _ => {}
        }
    }
}

struct Chain {
    order: [usize; SLOTS],
    wanted: [usize; SLOTS],
    /// Reordering happens in a moment of silence.
    fade: f32,
    fade_step: f32,
    output: Smooth,
    bypass: Smooth,
    delta: Smooth,
    glide: f32,
    dry: Delay,
}

pub struct Rack {
    /// In `MODULES` order for the chain; absent modules are None.
    slots: Vec<Option<Slot>>,
    chain: Option<Chain>,
    latency: usize,
    column: Telemetry,
    count: u32,
    column_length: u32,
}

impl Rack {
    pub fn single(module: Module, fs: f64, v: &Values) -> Self {
        Self::build(vec![Some(Slot::new(module, fs, v))], None, fs)
    }
    pub fn chain(fs: f64, v: &Values) -> Self {
        let shares = shares_delay(chain_defs(), v);
        let mut slots = MODULES.map(|m| {
            let absent = m.optional() && v[m.chain_index(m.bypass())] > 0.5;
            (!absent).then(|| Slot::new(m, fs, &m.from_chain(v)))
        });
        if shares {
            let wait = slots[SMOOTH].as_ref().map_or(0, |s| s.latency);
            if let Some(s) = &mut slots[POP] {
                s.unit = Unit::Pop(Pop::around(fs, &Module::Pop.from_chain(v), wait));
                (s.latency, s.shares) = (0, true);
                s.dry = Delay::new(0);
            }
        }
        let order = order(v[ORDER]);
        let latency = slots.iter().flatten().map(|s| s.latency).sum();
        let chain = Chain {
            order,
            wanted: order,
            fade: 1.0,
            fade_step: (1.0 / (0.005 * fs)) as f32,
            output: Smooth::at(1.0),
            bypass: Smooth::at(0.0),
            delta: Smooth::at(0.0),
            glide: pole(8.0, fs),
            dry: Delay::new(latency),
        };
        let mut rack = Self::build(slots.into(), Some(chain), fs);
        rack.slots.iter_mut().flatten().for_each(|s| s.key_delay = Delay::new(latency));
        rack.place();
        rack.set_params(v);
        rack.reset();
        rack
    }
    fn build(slots: Vec<Option<Slot>>, chain: Option<Chain>, fs: f64) -> Self {
        let latency = slots.iter().flatten().map(|s| s.latency).sum();
        let column_length = (fs / COLUMNS_PER_SECOND).round().max(1.0) as u32;
        Self { slots, chain, latency, column: Telemetry::default(), count: 0, column_length }
    }
    /// Work out how much latency lies before each module.
    fn place(&mut self) {
        let Some(c) = &self.chain else { return };
        let mut behind = 0;
        for m in c.order {
            if let Some(s) = &mut self.slots[m] {
                s.behind = behind;
                behind += s.latency;
            }
        }
    }
    pub fn latency(&self) -> usize {
        self.latency
    }
    pub fn reset(&mut self) {
        self.slots.iter_mut().flatten().for_each(Slot::reset);
        if let Some(c) = &mut self.chain {
            c.order = c.wanted;
            c.fade = 1.0;
            c.dry.clear();
            c.output.now = c.output.target;
            c.bypass.now = c.bypass.target;
            c.delta.now = c.delta.target;
        }
        self.place();
    }
    pub fn set_params(&mut self, v: &Values) {
        for s in self.slots.iter_mut().flatten() {
            if self.chain.is_none() {
                s.set_params(v);
            } else {
                s.set_params(&s.module.from_chain(v));
            }
        }
        if let Some(c) = &mut self.chain {
            c.wanted = order(v[ORDER]);
            c.output.target = lin(chain_defs()[CHAIN_OUTPUT].to_plain(v[CHAIN_OUTPUT]) as f32);
            c.bypass.target = v[CHAIN_BYPASS] as f32;
            c.delta.target = (v[chain_delta()] > 0.5 && v[CHAIN_BYPASS] < 0.5) as u8 as f32;
        }
    }
    pub fn tick(&mut self, x: [f32; 2], key: [f32; 2], shared: &Shared) -> [f32; 2] {
        // One bad sample must not poison the filters for good.
        let clean = |x: [f32; 2]| x.map(|s| if s.is_finite() { s } else { 0.0 });
        let (x, key) = (clean(x), clean(key));
        let focus = if self.chain.is_some() { (shared.focus.load(Relaxed) as usize).min(SLOTS - 1) } else { 0 };
        let order = self.chain.as_ref().map_or([0; SLOTS], |c| c.order);
        let count = if self.chain.is_some() { SLOTS } else { 1 };
        let mut y = x;
        let mut seen = Telemetry::default();
        let shares = matches!(self.slots.get(POP), Some(Some(s)) if s.shares);
        // Pop moves to right behind Smooth when it shares its delay.
        let steps = order[..count].iter().flat_map(|&m| match m {
            POP if shares => [None, None],
            SMOOTH if shares => [Some(SMOOTH), Some(POP)],
            _ => [Some(m), None],
        });
        for m in steps.flatten() {
            if shares && m == SMOOTH {
                if let Some(Slot { unit: Unit::Pop(u), .. }) = &mut self.slots[POP] {
                    u.listen(y);
                }
            }
            let Some(slot) = &mut self.slots[m] else { continue };
            let before = y;
            let (out, t) = slot.tick(y, key);
            y = out;
            if t.gain_db.abs() > slot.peak.abs() {
                slot.peak = t.gain_db;
            }
            if m == focus {
                seen = t;
                if matches!(slot.module, Module::Eq | Module::Smooth) {
                    let mono = |s: [f32; 2]| (s[0] + s[1]) * 0.5;
                    shared.scope.push([mono(before), mono(y)]);
                }
            }
        }
        if let Some(c) = &mut self.chain {
            let dry = c.dry.run(x, self.latency);
            let moving = c.order != c.wanted;
            c.fade = (c.fade + if moving { -c.fade_step } else { c.fade_step }).clamp(0.0, 1.0);
            let (gain, b, d) = (c.output.next(c.glide), c.bypass.next(c.glide), c.delta.next(c.glide));
            let level: f32 = if d > 0.0 { self.slots.iter().flatten().map(Slot::level).product() } else { 1.0 };
            y = if b == 1.0 {
                dry
            } else {
                std::array::from_fn(|i| {
                    let y = (y[i] - dry[i] * level * d) * gain * c.fade;
                    y + (dry[i] - y) * b
                })
            };
            if moving && c.fade == 0.0 {
                c.order = c.wanted;
                self.place();
            }
        }
        self.note(seen, focus, shared);
        y
    }
    fn note(&mut self, t: Telemetry, focus: usize, shared: &Shared) {
        let k = &mut self.column;
        k.input = k.input.max(t.input);
        k.output = k.output.max(t.output);
        k.key = k.key.max(t.key);
        if t.gain_db.abs() > k.gain_db.abs() {
            k.gain_db = t.gain_db;
        }
        self.count += 1;
        if self.count < self.column_length {
            return;
        }
        shared.columns.push(Column { input: db(k.input), output: db(k.output), key: db(k.key), gain: k.gain_db });
        (self.column, self.count) = (Telemetry::default(), 0);
        for (i, slot) in self.slots.iter_mut().enumerate() {
            let peak = slot.as_mut().map_or(0.0, |s| std::mem::take(&mut s.peak));
            shared.activity[i].store(peak.to_bits(), Relaxed);
        }
        if let Some(Some(s)) = self.slots.get_mut(focus) {
            s.report(shared);
        }
    }
}
