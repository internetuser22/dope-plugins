//! Dope Chain: a strip of modules to switch, choose and drag into order, over the chosen one's panel.

use super::bar::Key;
use super::canvas::{Align, Canvas};
use super::lcd;
use super::port::Port;
use super::typed::{Answer, Typed};
use super::view::*;
use super::{Panel, WIDTH};
use crate::plugin::Kind as Plugin;
use crate::rack::{self, chain_delta, orders, Module, CHAIN_BYPASS, CHAIN_OUTPUT, MODULES, ORDER, SLOTS};
use std::sync::atomic::Ordering::Relaxed;

pub const STRIP: f64 = 72.0;
const BYPASS: Rect = rect(868.0, 9.0, 80.0, 24.0);
const DELTA: Rect = rect(868.0, 39.0, 80.0, 24.0);
const OUTPUT: Rect = rect(776.0, 10.0, 84.0, 52.0);
const FIRST: f64 = 172.0;
const PITCH: f64 = 75.4;

fn tile(x: f64) -> Rect {
    rect(x, 9.0, 68.0, 54.0)
}
fn power(t: Rect) -> Rect {
    rect(t.x + 6.0, t.y + 23.0, 26.0, 17.0)
}

enum Hold {
    /// Position in the order, pointer offset within the tile, and whether it has really moved.
    Tile { place: usize, grip: f64, x: f64, moved: bool },
    Output { y: f64, value: f64, moved: bool },
}

pub struct ChainView {
    port: Port,
    panels: Vec<View>,
    focus: usize,
    hold: Option<Hold>,
    typed: Option<Typed>,
    pointer: (f64, f64),
    /// The mouse went down in the module's panel.
    below: bool,
    dirty: bool,
    seen_version: u32,
    seen_latency: u32,
    shown: [f32; SLOTS],
    ticks: u32,
}

impl ChainView {
    pub fn new(port: Port) -> Self {
        let panels = MODULES.map(|m| {
            let kind = match m {
                Module::Gate => Plugin::Gate,
                Module::Eq => Plugin::Eq,
                Module::Comp => Plugin::Comp,
                Module::Smooth => Plugin::Smooth,
                Module::Tape => Plugin::Tape,
                Module::Limiter => Plugin::Limiter,
                Module::Clip => Plugin::Clip,
                Module::Pop => Plugin::Pop,
            };
            View::new(kind, port.part(m))
        });
        let focus = (port.focus.load(Relaxed) as usize).min(SLOTS - 1);
        Self {
            port,
            panels: panels.into(),
            focus,
            hold: None,
            typed: None,
            pointer: (-1.0, -1.0),
            below: false,
            dirty: true,
            seen_version: 0,
            seen_latency: 0,
            shown: [0.0; SLOTS],
            ticks: 0,
        }
    }
    fn order(&self) -> [usize; SLOTS] {
        rack::order(self.port.get(ORDER))
    }
    fn show(&mut self, module: usize) {
        if module != self.focus {
            self.panels[self.focus].release();
            self.focus = module;
            self.port.focus.store(module as u32, Relaxed);
            self.port.drain();
            self.panels[module].restart();
        }
        self.dirty = true;
    }
    /// The order that letting go of a tile at `x` would give.
    fn moved_to(&self, place: usize, x: f64) -> [usize; SLOTS] {
        let target = (((x - FIRST) / PITCH).round().max(0.0) as usize).min(SLOTS - 1);
        let mut order = self.order().to_vec();
        let module = order.remove(place);
        order.insert(target, module);
        std::array::from_fn(|i| order[i])
    }

    fn draw_strip(&self, c: &Canvas) {
        c.color(BACK);
        c.rect(0.0, 0.0, WIDTH, STRIP);
        c.fill();
        logo(c, 31.0, "DOPE", "CHAIN");
        let rate = self.port.sample_rate.load(Relaxed) as f64;
        c.color(LABEL);
        c.text(44.0, 54.0, 10.5, false, Align::Left, &format!("{:.1} ms delay", self.seen_latency as f64 / rate * 1000.0));
        let hot = |r: Rect| r.has(self.pointer.0, self.pointer.1);
        let (order, held) = match self.hold {
            Some(Hold::Tile { place, x, moved: true, .. }) => (self.moved_to(place, x), Some((self.order()[place], x))),
            _ => (self.order(), None),
        };
        c.color(SLATE);
        for i in 0..SLOTS - 1 {
            let x = FIRST + PITCH * i as f64 + 69.7;
            c.polyline([(x, 32.0), (x + 4.0, 36.0), (x, 40.0)].into_iter());
            c.stroke(1.6);
        }
        // The one being dragged goes last, on top.
        let mut places: Vec<(usize, f64)> =
            order.iter().enumerate().map(|(i, &m)| (m, FIRST + PITCH * i as f64)).collect();
        if let Some((module, x)) = held {
            places.retain(|p| p.0 != module);
            places.push((module, x));
        }
        for (module, x) in places {
            let (m, t) = (MODULES[module], tile(x));
            let on = !self.port.on(m.chain_base() + m.bypass());
            let focused = module == self.focus;
            panel(c, t, if focused { 0x262c35 } else { TILE }, if focused { ACCENT } else if hot(t) { SLATE } else { BORDER });
            c.color(if on { TEXT } else { SLATE });
            c.text(t.x + 7.0, t.y + 17.0, 12.0, true, Align::Left, &m.name().to_uppercase());
            pill(c, power(t), if on { "On" } else { "Off" }, on, hot(power(t)), false);
            let change = if on { self.shown[module] as f64 } else { 0.0 };
            let len = (change.abs() / 24.0).min(1.0) * 19.0;
            for k in 0..19 {
                c.color_a(AMBER, if (k as f64) < len { 1.0 } else { 0.13 });
                c.rect(c.snap(t.x + 7.0 + k as f64 * 3.0), c.snap(t.y + 45.0), 2.0, 4.0);
                c.fill();
            }
            if on {
                lcd::text(c, t.x + 63.0, t.y + 31.5, 1.5, Align::Right, AMBER, 1.0, &if change.abs() < 9.95 { format!("{:.1}", change + 0.0) } else { format!("{change:.0}") });
            }
        }
        panel(c, OUTPUT, TILE, if hot(OUTPUT) { SLATE } else { BORDER });
        c.color(LABEL);
        c.text(OUTPUT.x + OUTPUT.w / 2.0, OUTPUT.y + 17.0, 10.5, false, Align::Center, "OUTPUT DB");
        if let Some(t) = &self.typed {
            t.draw(c, rect(OUTPUT.x + 5.0, OUTPUT.y + 22.0, OUTPUT.w - 10.0, 26.0));
        } else {
            let text = format!("{:+.1}", self.port.plain(CHAIN_OUTPUT) + 0.0);
            lcd::text(c, OUTPUT.x + OUTPUT.w / 2.0, OUTPUT.y + 35.0, 2.6, Align::Center, TEXT, 1.0, &text);
        }
        pill(c, BYPASS, "Bypass", self.port.on(CHAIN_BYPASS), hot(BYPASS), true);
        pill(c, DELTA, "Delta", self.port.on(chain_delta()), hot(DELTA), true);
    }
}

impl Panel for ChainView {
    fn typing(&self) -> bool {
        self.typed.is_some() || self.panels[self.focus].typing()
    }
    fn key(&mut self, key: Key) {
        let Some(t) = &mut self.typed else { return self.panels[self.focus].key(key) };
        self.dirty = true;
        match t.key(key) {
            Answer::More => return,
            Answer::Cancel => {}
            Answer::Set(v) => self.port.set_once(CHAIN_OUTPUT, v),
        }
        self.typed = None;
    }
    fn settle(&mut self) {
        self.panels[self.focus].settle();
        if let Some(t) = self.typed.take() {
            self.dirty = true;
            if let Some(v) = t.value() {
                self.port.set_once(CHAIN_OUTPUT, v);
            }
        }
    }
    fn press(&mut self, x: f64, y: f64, double: bool) {
        self.release();
        self.settle();
        self.pointer = (x, y);
        if y >= STRIP {
            self.below = true;
            return self.panels[self.focus].press(x, y - STRIP, double);
        }
        self.dirty = true;
        if BYPASS.has(x, y) {
            return self.port.set_once(CHAIN_BYPASS, 1.0 - self.port.get(CHAIN_BYPASS));
        }
        if DELTA.has(x, y) {
            return self.port.set_once(chain_delta(), 1.0 - self.port.get(chain_delta()));
        }
        if OUTPUT.has(x, y) {
            if double {
                return self.port.set_once(CHAIN_OUTPUT, self.port.defs[CHAIN_OUTPUT].host_default());
            }
            self.port.begin(CHAIN_OUTPUT);
            self.hold = Some(Hold::Output { y, value: self.port.get(CHAIN_OUTPUT), moved: false });
            return;
        }
        for (place, module) in self.order().into_iter().enumerate() {
            let left = FIRST + PITCH * place as f64;
            if power(tile(left)).has(x, y) {
                let i = MODULES[module].chain_base() + MODULES[module].bypass();
                self.port.set_once(i, 1.0 - self.port.get(i));
                return self.show(module);
            }
            if tile(left).has(x, y) {
                self.show(module);
                self.hold = Some(Hold::Tile { place, grip: x - left, x: left, moved: false });
                return;
            }
        }
    }
    fn motion(&mut self, x: f64, y: f64, fine: bool) {
        let was = std::mem::replace(&mut self.pointer, (x, y));
        match &mut self.hold {
            Some(Hold::Tile { place, grip, x: left, moved }) => {
                let home = FIRST + PITCH * *place as f64;
                *left = (x - *grip).clamp(FIRST - 20.0, FIRST + (SLOTS - 1) as f64 * PITCH + 20.0);
                *moved |= (*left - home).abs() > 6.0;
                self.dirty = true;
            }
            Some(Hold::Output { y: from, value, moved }) => {
                if !*moved && (*from - y).abs() < TAP {
                    return;
                }
                *moved = true;
                *value = (*value + (*from - y) * if fine { 0.0005 } else { 0.005 }).clamp(0.0, 1.0);
                *from = y;
                self.port.set(CHAIN_OUTPUT, *value);
                self.port.tell_host();
            }
            None => {
                if was.1 < STRIP || y < STRIP {
                    self.dirty = true;
                }
                if self.below || y >= STRIP {
                    self.panels[self.focus].motion(x, y - STRIP, fine);
                } else {
                    self.panels[self.focus].leave();
                }
            }
        }
    }
    fn release(&mut self) {
        if std::mem::take(&mut self.below) {
            self.panels[self.focus].release();
        }
        match self.hold.take() {
            Some(Hold::Tile { place, x, moved: true, .. }) => {
                let order = self.moved_to(place, x);
                if let Some(i) = orders().iter().position(|o| *o == order) {
                    self.port.set_once(ORDER, i as f64);
                }
                self.dirty = true;
            }
            Some(Hold::Output { moved, .. }) => {
                self.port.end(CHAIN_OUTPUT);
                if !moved {
                    self.typed = Some(Typed::new(CHAIN_OUTPUT, &self.port.defs[CHAIN_OUTPUT], self.port.get(CHAIN_OUTPUT)));
                    self.dirty = true;
                }
            }
            _ => {}
        }
    }
    fn leave(&mut self) {
        if self.hold.is_none() {
            self.pointer = (-1.0, -1.0);
            self.dirty = true;
            self.panels[self.focus].leave();
        }
    }
    fn wheel(&mut self, x: f64, y: f64, steps: f64, fine: bool) {
        if y >= STRIP {
            self.panels[self.focus].wheel(x, y - STRIP, steps, fine);
        } else if OUTPUT.has(x, y) && self.hold.is_none() {
            let step = steps * if fine { 0.1 } else { 0.5 } / 48.0;
            self.port.set_once(CHAIN_OUTPUT, self.port.get(CHAIN_OUTPUT) + step);
        }
    }
    fn draw(&mut self, c: &Canvas, everything: bool) -> Option<(f64, f64)> {
        self.ticks = self.ticks.wrapping_add(1);
        let version = self.port.version();
        if version != self.seen_version {
            self.seen_version = version;
            self.dirty = true;
        }
        let latency = self.port.latency.load(Relaxed);
        if latency != self.seen_latency {
            self.seen_latency = latency;
            self.dirty = true;
        }
        if self.ticks % 3 == 0 {
            for (i, shown) in self.shown.iter_mut().enumerate() {
                let now = f32::from_bits(self.port.activity[i].load(Relaxed));
                let next = if now.abs() > shown.abs() { now } else { *shown + (now - *shown) * 0.3 };
                if (next - *shown).abs() > 0.02 {
                    self.dirty = true;
                }
                *shown = next;
            }
        }
        let top = c.origin();
        c.set_origin(top + STRIP);
        let below = self.panels[self.focus].draw(c, everything);
        c.set_origin(top);
        let below = below.map(|(a, b)| (a + STRIP, b + STRIP));
        if !std::mem::take(&mut self.dirty) && !everything {
            return below;
        }
        self.draw_strip(c);
        Some((0.0, below.map_or(STRIP, |b| b.1)))
    }
}

