//! Layout, drawing and mouse handling, in logical coordinates.

use super::bar::Key;
use super::canvas::{Align, Canvas, Rgb};
use super::lcd;
use super::tube::Tube;
use super::typed::{Answer, Typed};
use super::port::Port;
use super::spectrum::{self, Analyser};
use super::{Panel, HEIGHT, WIDTH};
use crate::comp::{self, CompCurve};
use crate::dsp::{GainCurve, Style};
use crate::params as p;
use crate::rack::Module;
use crate::plugin::Kind as Plugin;
use crate::shared::Column;
use crate::{clip, eq, limiter, pop, tape};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::f64::consts::PI;
use std::sync::atomic::Ordering::Relaxed;

pub const BACK: Rgb = 0x121418;
pub const BAR: Rgb = 0x16191e;
pub const CARD: Rgb = 0x1b1e24;
pub const TILE: Rgb = 0x20242b;
pub const TRACK: Rgb = 0x14171c;
pub const SCREEN: Rgb = 0x0c1015;
pub const BORDER: Rgb = 0x2a2f38;
pub const GRID: Rgb = 0x272c34;
pub const LABEL: Rgb = 0x8b93a2;
pub const TEXT: Rgb = 0xe8ebf0;
pub const ACCENT: Rgb = 0x3ad6c5;
pub const AMBER: Rgb = 0xffb454;
pub const CORAL: Rgb = 0xff6b6b;
pub const SLATE: Rgb = 0x56627a;

#[derive(Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}
pub const fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect { x, y, w, h }
}
impl Rect {
    pub fn has(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

// History and transfer curve share one vertical dB axis.
const DISPLAY: Rect = rect(0.0, 48.0, WIDTH, 264.0);
const METERS: Rect = rect(12.0, 54.0, 140.0, 252.0);
const HISTORY: Rect = rect(200.0, 84.0, 470.0, 210.0);
const CURVE: Rect = rect(704.0, 84.0, 232.0, 210.0);
const BAND: Rect = rect(188.0, 480.0, 232.0, 76.0);
const DB_RANGE: f64 = 80.0;

fn db_y(d: f64) -> f64 {
    HISTORY.y + 6.0 - d.clamp(-DB_RANGE, 0.0) / DB_RANGE * (HISTORY.h - 12.0)
}
fn db_x(d: f64) -> f64 {
    CURVE.x + 6.0 + (d.clamp(-DB_RANGE, 0.0) + DB_RANGE) / DB_RANGE * (CURVE.w - 12.0)
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    /// `tile` knobs bring their own card.
    Knob { label: &'static str, tile: bool },
    Segments(&'static [&'static str]),
    Toggle { label: &'static str, alert: bool },
    /// Drag vertically to move the threshold.
    History,
    /// Drag sideways for threshold, vertically for ratio.
    Curve,
    /// Two draggable filter edges.
    Band,
    /// Equaliser: the points on the display, and the row of band buttons.
    Nodes,
    Bands,
    /// Smooth: the edges of its two ranges.
    Edges,
    /// Clip: the highest true peaks; a click starts them over.
    Peaks,
    /// Tape: its frequency response, to look at only.
    Response,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Widget {
    pub param: usize,
    pub area: Rect,
    pub kind: Kind,
}

pub(super) const fn widget(param: usize, area: Rect, kind: Kind) -> Widget {
    Widget { param, area, kind }
}

/// Where the plugins that share this panel keep what it shows.
struct Ids {
    threshold: usize,
    ratio: Option<usize>,
    external: Option<usize>,
    hp: usize,
    lp: usize,
}

fn comp_widgets() -> Vec<Widget> {
    let mut w = vec![
        widget(comp::STYLE, rect(152.0, 11.0, 440.0, 24.0), Kind::Segments(comp::STYLES)),
        widget(Module::Comp.delta().unwrap(), rect(780.0, 11.0, 80.0, 24.0), Kind::Toggle { label: "Delta", alert: true }),
        widget(comp::BYPASS, rect(868.0, 11.0, 80.0, 24.0), Kind::Toggle { label: "Bypass", alert: true }),
        widget(comp::THRESHOLD, HISTORY, Kind::History),
        widget(comp::THRESHOLD, CURVE, Kind::Curve),
        widget(comp::KEY_HP, BAND, Kind::Band),
        widget(comp::KEY_SOURCE, rect(24.0, 490.0, 150.0, 24.0), Kind::Segments(&["Internal", "External"])),
        widget(comp::KEY_LISTEN, rect(24.0, 530.0, 150.0, 24.0), Kind::Toggle { label: "Listen to key", alert: true }),
        widget(comp::LINK, rect(472.0, 466.0, 76.0, 118.0), Kind::Knob { label: "Link", tile: false }),
        widget(comp::LOOKAHEAD, rect(624.0, 490.0, 308.0, 24.0), Kind::Segments(comp::LOOKAHEADS)),
        widget(comp::AUTO_RELEASE, rect(626.0, 542.0, 148.0, 24.0), Kind::Toggle { label: "Auto release", alert: false }),
        widget(comp::AUTO_GAIN, rect(782.0, 542.0, 148.0, 24.0), Kind::Toggle { label: "Auto gain", alert: false }),
    ];
    let main = [
        (comp::THRESHOLD, "Threshold"),
        (comp::RATIO, "Ratio"),
        (comp::KNEE, "Knee"),
        (comp::RANGE, "Range"),
        (comp::ATTACK, "Attack"),
        (comp::RELEASE, "Release"),
        (comp::MIX, "Mix"),
        (comp::OUTPUT, "Output"),
    ];
    for (i, (param, label)) in main.into_iter().enumerate() {
        w.push(widget(param, rect(12.0 + 118.3 * i as f64, 316.0, 108.0, 124.0), Kind::Knob { label, tile: true }));
    }
    w
}

/// A row of eight knobs in the middle of the panel.
fn row(knobs: [(usize, &'static str); 8]) -> impl Iterator<Item = Widget> {
    knobs.into_iter().enumerate().map(|(i, (param, label))| {
        widget(param, rect(12.0 + 118.3 * i as f64, 316.0, 108.0, 124.0), Kind::Knob { label, tile: true })
    })
}

fn limiter_widgets() -> Vec<Widget> {
    use limiter::*;
    let mut w = vec![
        widget(MODE, rect(176.0, 11.0, 190.0, 24.0), Kind::Segments(MODES)),
        widget(Module::Limiter.delta().unwrap(), rect(780.0, 11.0, 80.0, 24.0), Kind::Toggle { label: "Delta", alert: true }),
        widget(BYPASS, rect(868.0, 11.0, 80.0, 24.0), Kind::Toggle { label: "Bypass", alert: true }),
        widget(THRESHOLD, HISTORY, Kind::History),
        widget(THRESHOLD, CURVE, Kind::Curve),
        widget(KEY_HP, BAND, Kind::Band),
        widget(KEY_SOURCE, rect(24.0, 490.0, 150.0, 24.0), Kind::Segments(&["Internal", "External"])),
        widget(KEY_LISTEN, rect(24.0, 530.0, 150.0, 24.0), Kind::Toggle { label: "Listen to key", alert: true }),
        widget(LINK, rect(472.0, 466.0, 76.0, 118.0), Kind::Knob { label: "Link", tile: false }),
        widget(CEILING_ON, rect(626.0, 490.0, 148.0, 24.0), Kind::Toggle { label: "Hold ceiling", alert: false }),
        widget(AUTO_RECOVERY, rect(626.0, 542.0, 148.0, 24.0), Kind::Toggle { label: "Auto recovery", alert: false }),
        widget(AUTO_GAIN, rect(782.0, 542.0, 148.0, 24.0), Kind::Toggle { label: "Auto gain", alert: false }),
    ];
    w.extend(row([
        (DRIVE, "Drive"), (THRESHOLD, "Threshold"), (ATTACK, "Attack"), (RECOVERY, "Recovery"), (COLOUR, "Colour"),
        (MIX, "Mix"), (MAKEUP, "Makeup"), (CEILING, "Ceiling"),
    ]));
    w
}

const RESPONSE: Rect = rect(24.0, 480.0, 562.0, 100.0);

fn tape_widgets() -> Vec<Widget> {
    use tape::*;
    let mut w = vec![
        widget(MODE, rect(434.0, 11.0, 190.0, 24.0), Kind::Segments(MODES)),
        widget(SPEED, rect(152.0, 11.0, 270.0, 24.0), Kind::Segments(SPEEDS)),
        widget(Module::Tape.delta().unwrap(), rect(780.0, 11.0, 80.0, 24.0), Kind::Toggle { label: "Delta", alert: true }),
        widget(BYPASS, rect(868.0, 11.0, 80.0, 24.0), Kind::Toggle { label: "Bypass", alert: true }),
        widget(BUMP, RESPONSE, Kind::Response),
        widget(MATCH, rect(626.0, 490.0, 148.0, 24.0), Kind::Toggle { label: "Match level", alert: false }),
    ];
    w.extend(row([
        (DRIVE, "Drive"), (BIAS, "Bias"), (BUMP, "Bump"), (WEAR, "Wear"), (WOW, "Wow"), (HISS, "Hiss"), (MIX, "Mix"),
        (OUTPUT, "Output"),
    ]));
    w
}

const PEAKS: Rect = rect(485.0, 316.0, 463.0, 124.0);
const PEAK_BARS: Rect = rect(12.0, 450.0, 586.0, 142.0);

fn clip_widgets() -> Vec<Widget> {
    use clip::*;
    let mut w = vec![
        widget(Module::Clip.delta().unwrap(), rect(780.0, 11.0, 80.0, 24.0), Kind::Toggle { label: "Delta", alert: true }),
        widget(BYPASS, rect(868.0, 11.0, 80.0, 24.0), Kind::Toggle { label: "Bypass", alert: true }),
        widget(CEILING, HISTORY, Kind::History),
        widget(CEILING, CURVE, Kind::Curve),
        widget(CEILING, PEAKS, Kind::Peaks),
        widget(TRUE_PEAK, rect(626.0, 490.0, 148.0, 24.0), Kind::Toggle { label: "Hold true peak", alert: false }),
    ];
    for (i, (param, label)) in [(DRIVE, "Drive"), (CEILING, "Ceiling"), (KNEE, "Knee"), (MIX, "Mix")].into_iter().enumerate() {
        w.push(widget(param, rect(12.0 + 118.3 * i as f64, 316.0, 108.0, 124.0), Kind::Knob { label, tile: true }));
    }
    w
}

const DETECTOR: Rect = rect(12.0, 450.0, 936.0, 142.0);

fn pop_widgets() -> Vec<Widget> {
    use pop::*;
    let mut w = vec![
        widget(Module::Pop.delta().unwrap(), rect(780.0, 11.0, 80.0, 24.0), Kind::Toggle { label: "Delta", alert: true }),
        widget(BYPASS, rect(868.0, 11.0, 80.0, 24.0), Kind::Toggle { label: "Bypass", alert: true }),
        widget(REALTIME, rect(736.0, 346.0, 100.0, 24.0), Kind::Toggle { label: "Realtime", alert: false }),
    ];
    let knobs = [
        (SENSITIVITY, "Sensitivity"), (FREQUENCY, "Frequency"), (MAX_CUT, "Max cut"), (RELEASE, "Release"), (MIX, "Mix"),
        (OUTPUT, "Output"),
    ];
    for (i, (param, label)) in knobs.into_iter().enumerate() {
        w.push(widget(param, rect(12.0 + 118.3 * i as f64, 316.0, 108.0, 124.0), Kind::Knob { label, tile: true }));
    }
    w
}

fn widgets() -> Vec<Widget> {
    let mut w = vec![
        widget(p::STYLE, rect(152.0, 11.0, 520.0, 24.0), Kind::Segments(p::STYLES)),
        widget(Module::Gate.delta().unwrap(), rect(780.0, 11.0, 80.0, 24.0), Kind::Toggle { label: "Delta", alert: true }),
        widget(p::BYPASS, rect(868.0, 11.0, 80.0, 24.0), Kind::Toggle { label: "Bypass", alert: true }),
        widget(p::THRESHOLD, HISTORY, Kind::History),
        widget(p::THRESHOLD, CURVE, Kind::Curve),
        widget(p::KEY_HP, BAND, Kind::Band),
        widget(p::KEY_SOURCE, rect(24.0, 480.0, 150.0, 24.0), Kind::Segments(&["Internal", "External"])),
        widget(p::CHANNELS, rect(24.0, 514.0, 150.0, 24.0), Kind::Segments(&["Stereo", "Mid", "Side"])),
        widget(p::KEY_LISTEN, rect(24.0, 548.0, 150.0, 24.0), Kind::Toggle { label: "Listen to key", alert: true }),
        widget(p::OVERSAMPLING, rect(846.0, 514.0, 92.0, 24.0), Kind::Segments(&["Off", "2x", "4x"])),
        // Sits on top of the lookahead tile's label, so it has to come first.
        widget(p::LOOKAHEAD_ON, rect(857.0, 322.0, 84.0, 20.0), Kind::Toggle { label: "Lookahead", alert: false }),
    ];
    let main = [
        (p::THRESHOLD, "Threshold"),
        (p::RATIO, "Ratio"),
        (p::RANGE, "Range"),
        (p::KNEE, "Knee"),
        (p::HYSTERESIS, "Hysteresis"),
        (p::ATTACK, "Attack"),
        (p::HOLD, "Hold"),
        (p::RELEASE, "Release"),
        (p::LOOKAHEAD, ""),
    ];
    for (i, (param, label)) in main.into_iter().enumerate() {
        let area = rect(12.0 + 105.0 * i as f64, 316.0, 96.0, 124.0);
        w.push(widget(param, area, Kind::Knob { label, tile: true }));
    }
    for (param, x, label) in [
        (p::KEY_GAIN, 432.0, "Key gain"),
        (p::LINK, 512.0, "Link"),
        (p::INPUT, 612.0, "Input"),
        (p::MIX, 692.0, "Mix"),
        (p::OUTPUT, 772.0, "Output"),
    ] {
        w.push(widget(param, rect(x, 466.0, 76.0, 118.0), Kind::Knob { label, tile: false }));
    }
    w
}

struct Drag {
    /// Went down on the number and has not moved: a click, to type a value
    tap: bool,
    widget: Widget,
    params: Vec<usize>,
    x: f64,
    y: f64,
    /// Unrounded values, so slow drags accumulate.
    values: Vec<f64>,
}

pub struct View {
    pub(super) plugin: Plugin,
    pub(super) shared: Port,
    pub(super) widgets: Vec<Widget>,
    pub(super) scope: super::align::Scope,
    history: VecDeque<Column>,
    pub(super) meters: Column,
    live: Column,
    idle_ticks: u32,
    hover: Option<Widget>,
    drag: Option<Drag>,
    typed: Option<Typed>,
    /// The mouse is over a number.
    over_number: bool,
    seen_version: u32,
    pub(super) dirty: bool,
    /// Peak marks for the input and output meters, and how long they still stay put.
    pub(super) holds: [(f64, u32); 2],
    pub(super) analyser: Option<Analyser>,
    /// The equaliser band being edited.
    pub(super) band: usize,
    pub(super) tubes: [RefCell<Tube>; 3],
}

const SILENT: Column = Column { input: -120.0, output: -120.0, key: -120.0, gain: 0.0 };

impl View {
    pub fn new(plugin: Plugin, shared: Port) -> Self {
        shared.drain(); // left over from when no window was open
        let widgets = match plugin {
            Plugin::Gate => widgets(),
            Plugin::Align => super::align::widgets(),
            Plugin::Comp => comp_widgets(),
            Plugin::Limiter => limiter_widgets(),
            Plugin::Tape => tape_widgets(),
            Plugin::Clip => clip_widgets(),
            Plugin::Pop => pop_widgets(),
            Plugin::Eq => spectrum::eq_widgets(0),
            Plugin::Smooth => spectrum::smooth_widgets(),
            Plugin::Chain => unreachable!("the chain has a panel of its own"),
        };
        Self {
            plugin,
            shared,
            widgets,
            scope: Default::default(),
            history: std::iter::repeat_n(SILENT, HISTORY.w as usize).collect(),
            meters: SILENT,
            live: SILENT,
            idle_ticks: 0,
            hover: None,
            drag: None,
            typed: None,
            over_number: false,
            seen_version: 0,
            dirty: true,
            holds: [(-120.0, 0); 2],
            analyser: None,
            band: 0,
            tubes: Default::default(),
        }
    }

    // ------------------------------------------------------------ editing

    /// Start over after another module's panel was showing.
    pub(super) fn restart(&mut self) {
        self.history.iter_mut().for_each(|c| *c = SILENT);
        (self.meters, self.live, self.idle_ticks) = (SILENT, SILENT, 0);
        self.holds = [(-120.0, 0); 2];
        self.analyser = None;
        self.dirty = true;
    }
    fn ids(&self) -> Ids {
        if matches!(self.plugin, Plugin::Clip | Plugin::Pop) {
            return Ids { threshold: clip::CEILING, ratio: None, external: None, hp: 0, lp: 0 };
        }
        if self.plugin == Plugin::Limiter {
            use limiter::*;
            Ids { threshold: THRESHOLD, ratio: None, external: Some(KEY_SOURCE), hp: KEY_HP, lp: KEY_LP }
        } else if self.plugin == Plugin::Comp {
            use comp::*;
            Ids { threshold: THRESHOLD, ratio: Some(RATIO), external: Some(KEY_SOURCE), hp: KEY_HP, lp: KEY_LP }
        } else {
            use p::*;
            Ids { threshold: THRESHOLD, ratio: Some(RATIO), external: Some(KEY_SOURCE), hp: KEY_HP, lp: KEY_LP }
        }
    }

    fn at(&self, x: f64, y: f64) -> Option<Widget> {
        self.widgets.iter().copied().find(|w| w.area.has(x, y))
    }
    /// The filter edge nearest to `x`.
    fn band_edge(&self, x: f64) -> usize {
        let pos = |i: usize| BAND.x + self.shared.get(i) * BAND.w;
        let Ids { hp: low, lp: high, .. } = self.ids();
        let (hp, lp) = (pos(low), pos(high));
        if (hp - lp).abs() < 1.0 {
            return if x < hp { low } else { high };
        }
        if (x - hp).abs() <= (x - lp).abs() { low } else { high }
    }
}

/// How far the mouse moves before a click becomes a drag
pub(super) const TAP: f64 = 3.0;

impl Widget {
    /// Where a knob shows its value.
    fn number(&self) -> Option<Rect> {
        let Kind::Knob { tile, .. } = self.kind else { return None };
        let (a, y) = (self.area, self.area.y + if tile { 102.0 } else { 86.0 });
        let w = (a.w - 4.0).min(90.0);
        Some(rect(a.x + (a.w - w) / 2.0, y - 14.0, w, 28.0))
    }
}

impl Panel for View {
    fn typing(&self) -> bool {
        self.typed.is_some()
    }
    fn key(&mut self, key: Key) {
        let Some(t) = &mut self.typed else { return };
        self.dirty = true;
        let param = t.param;
        match t.key(key) {
            Answer::More => return,
            Answer::Cancel => {}
            Answer::Set(v) => self.shared.set_once(param, v),
        }
        self.typed = None;
    }
    fn settle(&mut self) {
        if let Some(t) = self.typed.take() {
            self.dirty = true;
            if let Some(v) = t.value() {
                self.shared.set_once(t.param, v);
            }
        }
    }
    fn press(&mut self, x: f64, y: f64, double: bool) {
        self.release();
        self.settle();
        let Some(widget) = self.at(x, y) else { return };
        let params = match widget.kind {
            Kind::Segments(options) => {
                let i = (x - widget.area.x) / widget.area.w * options.len() as f64;
                return self.shared.set_once(widget.param, i.floor());
            }
            Kind::Toggle { .. } => {
                return self.shared.set_once(widget.param, 1.0 - self.shared.get(widget.param));
            }
            Kind::Response => return,
            Kind::Peaks => {
                self.shared.reset_peaks.store(true, Relaxed);
                self.dirty = true;
                return;
            }
            Kind::Curve => std::iter::once(self.ids().threshold).chain(self.ids().ratio).collect(),
            Kind::Nodes if double => return self.toggle_node(x, y),
            Kind::Nodes => {
                let Some(band) = self.node_at(x, y) else { return };
                self.select(band);
                let b = band * eq::PER_BAND;
                // A cut or a notch has no gain to drag.
                let gain = eq::has_gain(self.shared.get(b + eq::SHAPE) as usize);
                [b + eq::FREQ, b + eq::GAIN][..if gain { 2 } else { 1 }].to_vec()
            }
            Kind::Bands => {
                let i = (x - widget.area.x) / widget.area.w * eq::BANDS as f64;
                return self.select(i as usize);
            }
            Kind::Edges => vec![self.edge_at(x, y)],
            Kind::Band => vec![self.band_edge(x)],
            _ => vec![widget.param],
        };
        if double {
            for &i in &params {
                self.shared.set_once(i, self.shared.defs[i].host_default());
            }
            return;
        }
        params.iter().for_each(|&i| self.shared.begin(i));
        let values = params.iter().map(|&i| self.shared.get(i)).collect();
        self.drag = Some(Drag { tap: widget.number().is_some_and(|n| n.has(x, y)), widget, params, x, y, values });
        self.dirty = true;
    }

    fn motion(&mut self, x: f64, y: f64, fine: bool) {
        let Some(d) = &mut self.drag else {
            let hover = self.at(x, y);
            let over = hover.and_then(|w| w.number()).is_some_and(|n| n.has(x, y));
            if hover != self.hover || over != self.over_number {
                (self.hover, self.over_number) = (hover, over);
                self.dirty = true;
            }
            return;
        };
        if d.tap && (x - d.x).hypot(y - d.y) < TAP {
            return;
        }
        d.tap = false;
        let speed = if fine { 0.1 } else { 1.0 };
        let (dx, dy) = ((x - d.x) * speed, (d.y - y) * speed);
        let from = (d.x, d.y);
        (d.x, d.y) = (x, y);
        match d.widget.kind {
            Kind::History => d.values[0] += dy / HISTORY.h,
            Kind::Curve => {
                d.values[0] += dx / CURVE.w;
                // Pull the bent end down for more: below the threshold for a gate, above it for a compressor.
                if let Some(ratio) = d.values.get_mut(1) {
                    *ratio -= dy / 200.0;
                }
            }
            Kind::Band => d.values[0] += dx / BAND.w,
            Kind::Nodes | Kind::Edges => {
                let (a, b) = (spectrum::on_plot(from.0, from.1), spectrum::on_plot(x, y));
                d.values[0] += (b.0 - a.0) * speed;
                if let Some(gain) = d.values.get_mut(1) {
                    *gain -= (b.1 - a.1) * speed;
                }
            }
            _ => d.values[0] += dy / 200.0,
        }
        for v in &mut d.values {
            *v = v.clamp(0.0, 1.0);
        }
        let changes: Vec<_> = d.params.iter().copied().zip(d.values.iter().copied()).collect();
        for (i, v) in changes {
            self.shared.set(i, v);
        }
        self.shared.tell_host();
    }

    fn release(&mut self) {
        if let Some(d) = self.drag.take() {
            d.params.iter().for_each(|&i| self.shared.end(i));
            if d.tap {
                let i = d.widget.param;
                self.typed = Some(Typed::new(i, &self.shared.defs[i], self.shared.get(i)));
            }
            self.dirty = true;
        }
    }

    fn leave(&mut self) {
        if self.drag.is_none() && self.hover.take().is_some() {
            self.dirty = true;
        }
    }

    fn wheel(&mut self, x: f64, y: f64, steps: f64, fine: bool) {
        if self.drag.is_some() {
            return;
        }
        let Some(w) = self.at(x, y) else { return };
        let i = match w.kind {
            Kind::Segments(_) | Kind::Toggle { .. } | Kind::Bands | Kind::Response | Kind::Peaks => return,
            Kind::Nodes => {
                if let Some(band) = self.node_at(x, y) {
                    self.select(band);
                }
                self.band * eq::PER_BAND + eq::Q
            }
            Kind::Edges => self.edge_at(x, y),
            Kind::Band => self.band_edge(x),
            _ => w.param,
        };
        self.shared.set_once(i, self.shared.get(i) + steps * if fine { 0.002 } else { 0.02 });
    }

    fn draw(&mut self, c: &Canvas, everything: bool) -> Option<(f64, f64)> {
        match self.plugin {
            Plugin::Align => return self.draw_align(c, everything),
            Plugin::Eq | Plugin::Smooth => return self.draw_spectral(c, everything),
            _ => {}
        }
        self.follow_columns();
        self.check_version(everything);
        let falling = self.idle_ticks < 200;

        if self.dirty {
            self.dirty = false;
            self.draw_panel(c);
            self.draw_display(c);
            self.draw_peaks(c);
            self.draw_detector(c);
            Some((0.0, HEIGHT))
        } else if falling {
            self.draw_display(c);
            self.draw_peaks(c);
            self.draw_detector(c);
            Some((DISPLAY.y, if matches!(self.plugin, Plugin::Clip | Plugin::Pop) { HEIGHT } else { DISPLAY.y + DISPLAY.h }))
        } else {
            None
        }
    }
}

impl View {
    /// Take in what the audio thread measured, and let the meters fall.
    pub(super) fn follow_columns(&mut self) {
        let mut fresh: Option<Column> = None;
        while let Some(col) = self.shared.columns.pop() {
            self.history.pop_front();
            self.history.push_back(col);
            let f = fresh.get_or_insert(col);
            f.input = f.input.max(col.input);
            f.output = f.output.max(col.output);
            f.key = f.key.max(col.key);
            f.gain = col.gain;
        }
        // Audio blocks can be longer than a frame; only fall back to rest once it really stops.
        self.idle_ticks = if fresh.is_some() { 0 } else { self.idle_ticks.saturating_add(1) };
        if let Some(f) = fresh {
            self.live = f;
        } else if self.idle_ticks == 20 {
            self.live = SILENT;
        }
        let fall = |now: &mut f32, to: f32| *now = if to > *now { to } else { (*now - 0.7).max(to) };
        fall(&mut self.meters.input, self.live.input);
        fall(&mut self.meters.output, self.live.output);
        for (hold, now) in self.holds.iter_mut().zip([self.meters.input as f64, self.meters.output as f64]) {
            if now >= hold.0 {
                *hold = (now, 60);
            } else if hold.1 > 0 {
                hold.1 -= 1;
            } else {
                hold.0 = (hold.0 - 0.6).max(now);
            }
        }
        self.meters.gain += (self.live.gain - self.meters.gain) * 0.5;
    }

    pub(super) fn check_version(&mut self, force: bool) {
        let version = self.shared.version();
        if version != self.seen_version || force {
            self.seen_version = version;
            self.dirty = true;
        }
    }

    fn hot(&self, w: &Widget) -> bool {
        match &self.drag {
            Some(d) => d.widget == *w,
            None => self.hover == Some(*w),
        }
    }

    fn draw_panel(&self, c: &Canvas) {
        let gate = self.plugin == Plugin::Gate;
        let (name, left, right) = match self.plugin {
            Plugin::Gate => ("GATE", "Sidechain", ""),
            Plugin::Limiter => ("LIMITER", "Sidechain", "Ceiling"),
            Plugin::Tape => ("TAPE", "Frequency response", "Level"),
            Plugin::Clip => ("CLIP", "", "True peak"),
            Plugin::Pop => ("POP", "", ""),
            _ => ("COMP", "Sidechain", "Lookahead"),
        };
        draw_frame(c, WIDTH, HEIGHT, "DOPE", name);
        if self.plugin != Plugin::Pop {
            card(c, rect(12.0, 450.0, 586.0, 142.0), left);
            card(c, rect(608.0, 450.0, 340.0, 142.0), right);
        }
        let fs = self.shared.sample_rate.load(Relaxed) as f64;
        let delay = match self.plugin {
            Plugin::Limiter => Some(limiter::latency(
                fs, self.shared.on(limiter::CEILING_ON), !self.shared.on(limiter::MODE),
            )),
            Plugin::Tape => Some(tape::latency(fs)),
            Plugin::Pop => Some(pop::latency(fs, self.shared.on(pop::REALTIME))),
            Plugin::Clip => Some(clip::latency(fs, self.shared.on(clip::TRUE_PEAK))),
            _ => None,
        };
        if let Some(n) = delay {
            let all: &crate::shared::Shared = &self.shared;
            let text = if self.plugin == Plugin::Pop && crate::rack::shares_delay(all.defs, &all.all()) {
                "shares Smooth's delay".to_string()
            } else {
                format!("{:.1} ms delay", n as f64 / fs * 1000.0)
            };
            c.color(LABEL);
            c.text(768.0, 27.0, 11.5, false, Align::Right, &text);
        }
        if self.plugin == Plugin::Pop {
            card(c, rect(722.0, 316.0, 226.0, 124.0), "");
            c.color(LABEL);
            let lines = ["No delay, for recording and", "playing live. The first few", "milliseconds of a pop get by."];
            for (i, line) in lines.into_iter().enumerate() {
                c.text(736.0, 392.0 + 16.0 * i as f64, 11.5, false, Align::Left, line);
            }
        }
        if self.plugin == Plugin::Clip {
            c.color(LABEL);
            c.text(626.0, 540.0, 11.5, false, Align::Left, "Trims what clipping lets swing past the ceiling");
            c.text(626.0, 556.0, 11.5, false, Align::Left, "between samples. Off, the delay is shorter.");
        }
        if gate {
            c.color(LABEL);
            c.text(892.0, 505.0, 10.5, false, Align::Center, "OVERSAMPLE");
        }
        self.draw_widgets(c);
    }

    pub(super) fn draw_widgets(&self, c: &Canvas) {
        // Back to front, so that the first match in `at` is also the one on top.
        for w in self.widgets.iter().rev() {
            match w.kind {
                Kind::Knob { label, tile } => self.draw_knob(c, w, label, tile),
                Kind::Segments(options) => self.draw_segments(c, w, options),
                Kind::Toggle { label, alert } => {
                    pill(c, w.area, label, self.shared.get(w.param) > 0.5, self.hot(w), alert)
                }
                Kind::Band => self.draw_band(c),
                Kind::Bands => self.draw_bands(c, w.area),
                Kind::Response => self.draw_tape_response(c),
                Kind::History | Kind::Curve | Kind::Peaks | Kind::Nodes | Kind::Edges => {}
            }
        }
    }

    fn enabled(&self, param: usize) -> bool {
        if self.plugin == Plugin::Eq && (eq::ATTACK..eq::ATTACK + eq::BANDS * eq::PER_BAND_TIMES).contains(&param) {
            return self.enabled((param - eq::ATTACK) / eq::PER_BAND_TIMES * eq::PER_BAND + eq::THRESHOLD);
        }
        if self.plugin == Plugin::Eq && param < eq::OUTPUT {
            let b = param - param % eq::PER_BAND;
            let gain = eq::has_gain(self.shared.get(b + eq::SHAPE) as usize);
            return self.shared.on(b + eq::ON)
                && match param - b {
                    eq::GAIN | eq::DYNAMIC => gain,
                    eq::THRESHOLD => gain && self.shared.plain(b + eq::DYNAMIC).abs() > 0.05,
                    _ => true,
                };
        }
        if self.plugin == Plugin::Limiter && matches!(param, limiter::ATTACK | limiter::COLOUR) {
            return self.shared.on(limiter::MODE); // Clean has its own attack, and no colour
        }
        if self.plugin == Plugin::Limiter && param == limiter::CEILING {
            return self.shared.on(limiter::CEILING_ON);
        }
        if self.plugin != Plugin::Gate {
            return true;
        }
        match param {
            p::LOOKAHEAD => self.shared.get(p::LOOKAHEAD_ON) > 0.5,
            p::LINK => self.shared.get(p::CHANNELS) < 0.5,
            _ => true,
        }
    }

    fn draw_knob(&self, c: &Canvas, w: &Widget, label: &str, tile: bool) {
        let a = w.area;
        let hot = self.hot(w);
        let alpha = if self.enabled(w.param) { 1.0 } else { 0.35 };
        if tile {
            panel(c, a, TILE, if hot { SLATE } else { BORDER });
        }
        let def = &self.shared.defs[w.param];
        let v = self.shared.get(w.param);
        let text = def.format(v);
        let (number, unit) = text.split_once(' ').unwrap_or((&text, ""));

        c.color_a(LABEL, alpha);
        if tile {
            c.text(a.x + 9.0, a.y + 19.0, 11.0, false, Align::Left, &label.to_uppercase());
            c.text(a.x + a.w - 9.0, a.y + 75.0, 10.5, false, Align::Right, unit);
        } else {
            c.text(a.x + a.w / 2.0, a.y + 10.0, 11.0, false, Align::Center, &label.to_uppercase());
        }

        let (x, y, r) = (a.x + a.w / 2.0, a.y + if tile { 54.0 } else { 46.0 }, 15.0);
        let (start, sweep) = (0.75 * PI, 1.5 * PI);
        let angle = start + sweep * v;
        c.color_a(if tile { 0x111418 } else { 0x0f1216 }, alpha);
        c.arc(x, y, r + 5.5, start, start + sweep);
        c.stroke(4.0);
        // Values with a natural centre fill from there, everything else from the left stop.
        let from = if def.min == -def.max { start + sweep / 2.0 } else { start };
        if (angle - from).abs() > 0.01 {
            let (lo, hi) = (from.min(angle), from.max(angle));
            for (width, strength) in [(9.0, 0.12), (6.0, 0.2), (3.0, 1.0)] {
                c.color_a(ACCENT, alpha * strength);
                c.arc(x, y, r + 5.5, lo, hi);
                c.stroke(width);
            }
        }
        c.circle(x, y, r);
        c.gradient(y - r, y + r, (if hot { 0x465062 } else { 0x39414e }, alpha), (0x1d2128, alpha));
        c.fill();
        c.color_a(0x4a5160, alpha);
        c.circle(x, y, r - 0.5);
        c.stroke(1.0);
        let (sin, cos) = angle.sin_cos();
        c.color_a(TEXT, alpha);
        c.line(x + cos * r * 0.35, y + sin * r * 0.35, x + cos * r * 0.8, y + sin * r * 0.8, 2.2);

        let color = if hot { ACCENT } else { TEXT };
        let area = w.number().unwrap_or(a);
        match &self.typed {
            Some(t) if t.param == w.param => t.draw(c, area),
            _ => {
                if hot && self.over_number && self.drag.is_none() {
                    c.color(SLATE);
                    c.rounded(area.x + 0.5, area.y + 0.5, area.w - 1.0, area.h - 1.0, 4.0);
                    c.stroke(1.0);
                }
                lcd::text(c, x, area.y + area.h / 2.0, 3.0, Align::Center, color, alpha, number);
            }
        }
        if !tile {
            c.color_a(LABEL, alpha);
            c.text(x, a.y + 111.0, 10.5, false, Align::Center, unit);
        }
    }

    fn draw_segments(&self, c: &Canvas, w: &Widget, options: &[&str]) {
        let each = w.area.w / options.len() as f64;
        let selected = self.shared.get(w.param) as usize;
        for (i, name) in options.iter().enumerate() {
            let area = rect(w.area.x + each * i as f64 + 2.0, w.area.y, each - 4.0, w.area.h);
            pill(c, area, name, i == selected, false, false);
        }
    }

    fn draw_band(&self, c: &Canvas) {
        let b = BAND;
        let ids = self.ids();
        let (hp, lp) = (self.shared.get(ids.hp), self.shared.get(ids.lp));
        let decades = (20000.0f64 / 20.0).log10();
        // 4th-order Butterworth magnitudes; a filter parked at its stop is off.
        let response = |n: f64| {
            let f = 20.0 * 10f64.powf(n * decades);
            let edge = |r: f64| -10.0 * (1.0 + r.powi(8)).log10();
            let cut = |h: f64| 20.0 * 10f64.powf(h * decades);
            (if hp > 0.0005 { edge(cut(hp) / f) } else { 0.0 }) + (if lp < 0.9995 { edge(f / cut(lp)) } else { 0.0 })
        };
        let (top, floor) = (b.y + 20.0, b.y + b.h);
        c.clipped(b.x, b.y, b.w, b.h, || {
            c.color(SCREEN);
            c.rect(b.x, b.y, b.w, b.h);
            c.fill();
            c.color(GRID);
            for f in [100.0f64, 1000.0, 10000.0] {
                let x = b.x + (f / 20.0).log10() / decades * b.w;
                c.line(x, b.y, x, b.y + b.h, 1.0);
            }
            let y = |n: f64| (top - response(n) * 1.3).min(floor + 4.0);
            let curve = || (0..=120).map(|i| i as f64 / 120.0).map(|n| (b.x + n * b.w, y(n)));
            c.polyline(std::iter::once((b.x, floor)).chain(curve()).chain(std::iter::once((b.x + b.w, floor))));
            c.gradient(top, floor, (ACCENT, 0.4), (ACCENT, 0.04));
            c.fill();
            c.polyline(curve());
            c.color(ACCENT);
            c.stroke(1.8);
            for (i, n) in [(ids.hp, hp), (ids.lp, lp)] {
                let held = matches!(&self.drag, Some(d) if d.params == [i]);
                c.color(if held { TEXT } else { AMBER });
                c.circle((b.x + n * b.w).clamp(b.x + 12.0, b.x + b.w - 12.0), (top + floor) / 2.0, 5.0);
                c.fill();
            }
        });
        self.tubes[2].borrow_mut().apply(c, b.x, b.y, b.w, b.h);
        c.color(LABEL);
        let label = |name: &str, i: usize| format!("{name} {}", self.shared.defs[i].format(self.shared.get(i)));
        c.text(b.x + 4.0, b.y + b.h + 17.0, 11.5, false, Align::Left, &label("High-pass", ids.hp));
        c.text(b.x + b.w - 4.0, b.y + b.h + 17.0, 11.5, false, Align::Right, &label("Low-pass", ids.lp));
    }

    /// The static curve as processed: gain in dB for a level, with the threshold moved by `shift`.
    fn curve(&self, shift: f32) -> Box<dyn Fn(f32) -> f32> {
        let v = |i| self.shared.plain(i) as f32;
        if self.plugin == Plugin::Limiter {
            let threshold = v(limiter::THRESHOLD) + shift;
            return Box::new(move |level| limiter::gain_db(level, threshold));
        }
        if self.plugin == Plugin::Clip {
            let (ceiling, knee) = (v(clip::CEILING) + shift, v(clip::KNEE));
            return Box::new(move |level| clip::gain_db(level, ceiling, knee));
        }
        if self.plugin == Plugin::Tape {
            let (bias, smooth) = (v(tape::BIAS) * 0.01, !self.shared.on(tape::MODE));
            return Box::new(move |level| tape::squash_db(level, bias, smooth));
        }
        if self.plugin == Plugin::Comp {
            let mut curve = CompCurve::from_values(&|i| self.shared.plain(i));
            curve.threshold += shift;
            return Box::new(move |level| curve.gain_db(level));
        }
        let curve = GainCurve {
            style: Style::from_index(self.shared.get(p::STYLE) as usize),
            threshold: v(p::THRESHOLD) + shift,
            ratio: v(p::RATIO),
            range: v(p::RANGE),
            knee: v(p::KNEE),
        };
        Box::new(move |level| curve.gain_db(level))
    }
    fn hysteresis(&self) -> f64 {
        if self.plugin == Plugin::Gate { self.shared.plain(p::HYSTERESIS) } else { 0.0 }
    }

    fn draw_display(&self, c: &Canvas) {
        c.color(BACK);
        c.rect(DISPLAY.x, DISPLAY.y, DISPLAY.w, DISPLAY.h);
        c.fill();
        let pop = self.plugin == Plugin::Pop;
        card(c, METERS, if pop { "Lows" } else { "Levels" });
        card(c, rect(162.0, 54.0, 520.0, 252.0), if pop { "Lows over time" } else { "History" });
        card(c, rect(692.0, 54.0, 256.0, 252.0), if pop { "Filter" } else { "Transfer" });
        let clip = self.plugin == Plugin::Clip;
        if self.plugin == Plugin::Limiter && self.shared.on(limiter::CEILING_ON) || clip && self.shared.on(clip::TRUE_PEAK) {
            let caught = f32::from_bits(self.shared.curve[0].load(Relaxed));
            c.color(if caught < -0.05 { AMBER } else { LABEL });
            c.text(936.0, 73.0, 10.5, false, Align::Right, &format!("{} {:.1} DB", if clip { "TRUE PEAK TRIM" } else { "CEILING CATCHES" }, -caught + 0.0));
        }
        for (x, color, name) in [(538.0, SLATE, "IN"), (576.0, ACCENT, "OUT"), (624.0, AMBER, match self.plugin {
            Plugin::Tape => "SQUASH",
            Plugin::Clip => "CLIP",
            Plugin::Pop => "CUT",
            _ => "GAIN",
        })] {
            c.color(color);
            c.rounded(x, 68.0, 9.0, 3.0, 1.5);
            c.fill();
            c.color(LABEL);
            c.text(x + 13.0, 73.0, 10.5, false, Align::Left, name);
        }
        for d in [0.0, -20.0, -40.0, -60.0, -80.0] {
            c.text(HISTORY.x - 8.0, db_y(d) + 4.0, 10.5, false, Align::Right, &format!("{d:.0}"));
        }
        self.draw_history(c);
        self.tubes[0].borrow_mut().apply(c, HISTORY.x, HISTORY.y, HISTORY.w, HISTORY.h);
        if pop { self.draw_pop_filter(c) } else { self.draw_curve(c) }
        self.tubes[1].borrow_mut().apply(c, CURVE.x, CURVE.y, CURVE.w, CURVE.h);
        self.draw_meters(c);
    }

    /// Pop's filter as it is this moment, over the deepest it may go.
    fn draw_pop_filter(&self, c: &Canvas) {
        let r = CURVE;
        let fs = self.shared.sample_rate.load(Relaxed) as f64;
        let (f0, most) = (self.shared.plain(pop::FREQUENCY), self.shared.plain(pop::MAX_CUT));
        let cut = if self.idle_ticks > 20 { 0.0 } else { self.live.gain as f64 };
        let x = |f: f64| r.x + (f / 20.0).ln() / 50f64.ln() * r.w;
        let y = |d: f64| r.y + 24.0 - d / 40.0 * (r.h - 34.0);
        let plot = |cut: f64| {
            let filter = pop::shelf(f0, cut, fs);
            (0..=120).map(move |i| 20.0 * 50f64.powf(i as f64 / 120.0)).map(move |f| (x(f), y(eq::magnitude_db(&filter, f, fs))))
        };
        c.clipped(r.x, r.y, r.w, r.h, || {
            c.color(SCREEN);
            c.rect(r.x, r.y, r.w, r.h);
            c.fill();
            c.color(GRID);
            for f in [50.0, 100.0, 200.0, 500.0] {
                c.line(x(f), r.y, x(f), r.y + r.h, 1.0);
            }
            for d in [0.0, -10.0, -20.0, -30.0, -40.0] {
                c.line(r.x, y(d), r.x + r.w, y(d), 1.0);
            }
            c.dash(&[4.0, 4.0]);
            c.color(SLATE);
            c.polyline(plot(-most));
            c.stroke(1.4);
            c.color_a(CORAL, 0.8);
            c.line(x(f0), r.y, x(f0), r.y + r.h, 1.2);
            c.dash(&[]);
            let floor = r.y + r.h;
            c.polyline(std::iter::once((r.x, floor)).chain(plot(cut)).chain(std::iter::once((r.x + r.w, floor))));
            c.gradient(r.y, floor, (ACCENT, 0.35), (ACCENT, 0.05));
            c.fill();
            c.color(ACCENT);
            c.polyline(plot(cut));
            c.stroke(2.4);
            c.color(LABEL);
            for (f, name) in [(50.0, "50"), (100.0, "100"), (200.0, "200"), (500.0, "500")] {
                c.text(x(f) + 4.0, floor - 12.0, 10.5, false, Align::Left, name);
            }
        });
        self.tubes[1].borrow_mut().apply(c, r.x, r.y, r.w, r.h);
    }

    /// How far the air under the voice sticks out, against where it counts as a pop.
    fn draw_detector(&self, c: &Canvas) {
        if self.plugin != Plugin::Pop {
            return;
        }
        const LOW: f64 = -30.0;
        const HIGH: f64 = 20.0;
        let a = DETECTOR;
        card(c, a, "Pop detector");
        let seen = if self.idle_ticks > 20 { -60.0 } else { f32::from_bits(self.shared.curve[0].load(Relaxed)) as f64 };
        let popping = seen > 0.0;
        c.color(if popping { CORAL } else { LABEL });
        c.text(a.x + a.w - 12.0, a.y + 19.0, 11.0, popping, Align::Right, if popping { "POP" } else { "LISTENING" });
        let (left, width, top) = (a.x + 16.0, 904.0, a.y + 40.0);
        let columns = (width / 4.0) as usize;
        for k in 0..columns {
            let d = LOW + (k as f64 + 0.5) / columns as f64 * (HIGH - LOW);
            c.color_a(if d > 0.0 { CORAL } else { ACCENT }, if d < seen { 1.0 } else { 0.11 });
            for row in 0..10 {
                c.rect(c.snap(left + k as f64 * 4.0 + 1.0), c.snap(top + row as f64 * 4.0 + 1.0), 2.0, 2.0);
            }
            c.fill();
        }
        let line = left + -LOW / (HIGH - LOW) * width;
        c.color(TEXT);
        c.dash(&[4.0, 3.0]);
        c.line(line, top - 6.0, line, top + 46.0, 1.4);
        c.dash(&[]);
        c.color(LABEL);
        c.text(left, top + 64.0, 11.0, false, Align::Left, "VOICE");
        c.text(line, top + 64.0, 11.0, false, Align::Center, "CUTS FROM HERE");
        c.text(left + width, top + 64.0, 11.0, false, Align::Right, "PLOSIVE");
        c.text(left, top + 86.0, 11.5, false, Align::Left, "How far the air below the voice sticks out. Sensitivity moves the line closer to the voice.");
    }

    /// Clip's true-peak meter: the highest so far in figures, and left and right on a fine scale.
    fn draw_peaks(&self, c: &Canvas) {
        if self.plugin != Plugin::Clip {
            return;
        }
        let level = |i: usize| f32::from_bits(self.shared.peaks[i].load(Relaxed)) as f64;
        let quiet = self.idle_ticks > 20;
        let ceiling = self.shared.plain(clip::CEILING);
        // Meters differ by a few hundredths; only colour what is really over.
        let color = |d: f64| if d > ceiling + 0.05 { CORAL } else { TEXT };

        let a = PEAKS;
        let hot = self.hover.is_some_and(|w| w.kind == Kind::Peaks);
        panel(c, a, TILE, if hot { SLATE } else { BORDER });
        c.color(LABEL);
        c.text(a.x + 12.0, a.y + 19.0, 11.0, false, Align::Left, "HIGHEST TRUE PEAK");
        c.color(if hot { ACCENT } else { LABEL });
        c.text(a.x + a.w - 12.0, a.y + 19.0, 10.5, false, Align::Right, "CLICK TO RESET");
        for (i, name) in ["L", "R"].iter().enumerate() {
            let (x, most) = (a.x + a.w * (0.25 + 0.5 * i as f64), level(2 + i));
            let text = if most < -99.0 { "-".to_string() } else { format!("{:.2}", most + 0.0) };
            lcd::text(c, x, a.y + 70.0, 4.0, Align::Center, color(most), 1.0, &text);
            c.color(LABEL);
            c.text(x, a.y + 108.0, 10.5, false, Align::Center, &format!("{name}  dBTP"));
        }

        let b = PEAK_BARS;
        card(c, b, "True peak now");
        const LOW: f64 = -24.0;
        const HIGH: f64 = 3.0;
        let (left, width) = (b.x + 34.0, 536.0);
        let x = |d: f64| left + ((d - LOW) / (HIGH - LOW)).clamp(0.0, 1.0) * width;
        for i in 0..2 {
            let y = b.y + 34.0 + 34.0 * i as f64;
            c.color(LABEL);
            c.text(b.x + 14.0, y + 17.0, 11.5, true, Align::Left, ["L", "R"][i]);
            let (now, most) = (if quiet { -120.0 } else { level(i) }, level(2 + i));
            let columns = (width / 4.0) as usize;
            let mark = (most > LOW).then(|| ((x(most) - left) / 4.0) as usize);
            for k in 0..columns {
                let d = LOW + (k as f64 + 0.5) / columns as f64 * (HIGH - LOW);
                if mark.map(|m| m.min(columns - 1)) == Some(k) {
                    c.color(color(most));
                } else {
                    let tint = if d > ceiling + 0.1 { CORAL } else if d > ceiling - 3.0 { AMBER } else { ACCENT };
                    c.color_a(tint, if d < now { 1.0 } else { 0.11 });
                }
                for row in 0..6 {
                    c.rect(c.snap(left + k as f64 * 4.0 + 1.0), c.snap(y + row as f64 * 4.0 + 1.0), 2.0, 2.0);
                }
                c.fill();
            }
        }
        for d in [-24.0, -18.0, -12.0, -9.0, -6.0, -3.0, 0.0, 3.0] {
            c.color(LABEL);
            c.text(x(d), b.y + 116.0, 10.5, false, Align::Center, &format!("{d:+.0}").replace("+0", "0"));
        }
        c.color(CORAL);
        c.dash(&[4.0, 3.0]);
        c.line(x(ceiling), b.y + 30.0, x(ceiling), b.y + 104.0, 1.4);
        c.dash(&[]);
        c.text(x(ceiling), b.y + 131.0, 10.5, false, Align::Center, "CEILING");
    }

    fn draw_tape_response(&self, c: &Canvas) {
        let r = RESPONSE;
        let machine = tape::Machine::from_values(&|i| self.shared.plain(i));
        let x = |f: f64| r.x + (f / 20.0).ln() / 1000f64.ln() * r.w;
        let y = |d: f64| r.y + 8.0 + (6.0 - d) / 24.0 * (r.h - 8.0);
        c.clipped(r.x, r.y, r.w, r.h, || {
            c.color(SCREEN);
            c.rect(r.x, r.y, r.w, r.h);
            c.fill();
            c.color(GRID);
            for f in [50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10000.0] {
                c.line(x(f), r.y, x(f), r.y + r.h, 1.0);
            }
            for d in [6.0, 0.0, -6.0, -12.0] {
                c.line(r.x, y(d), r.x + r.w, y(d), 1.0);
            }
            let curve = || {
                (0..=180).map(|i| 20.0 * 1000f64.powf(i as f64 / 180.0)).map(|f| (x(f), y(machine.response_db(f)).min(r.y + r.h + 4.0)))
            };
            let floor = r.y + r.h;
            c.polyline(std::iter::once((r.x, floor)).chain(curve()).chain(std::iter::once((r.x + r.w, floor))));
            c.gradient(r.y, floor, (ACCENT, 0.4), (ACCENT, 0.04));
            c.fill();
            c.polyline(curve());
            c.color(ACCENT);
            c.stroke(1.8);
            c.color(LABEL);
            for (f, name) in [(50.0, "50"), (200.0, "200"), (1000.0, "1k"), (5000.0, "5k"), (10000.0, "10k")] {
                c.text(x(f) + 4.0, floor - 8.0, 10.5, false, Align::Left, name);
            }
            for d in [6.0, 0.0, -6.0] {
                c.text(r.x + r.w - 14.0, y(d) + 11.0, 10.5, false, Align::Right, &format!("{d:+.0}").replace("+0", "0"));
            }
        });
        self.tubes[2].borrow_mut().apply(c, r.x, r.y, r.w, r.h);
    }

    fn draw_history(&self, c: &Canvas) {
        let h = HISTORY;
        let bottom = h.y + h.h;
        let upward = self.plugin == Plugin::Gate && self.shared.get(p::STYLE) as usize == Style::Upward as usize;
        let trace = |pick: fn(&Column) -> f32| {
            self.history.iter().enumerate().map(move |(i, col)| (h.x + i as f64 + 0.5, db_y(pick(col) as f64)))
        };
        let area = |pick: fn(&Column) -> f32| {
            std::iter::once((h.x, bottom)).chain(trace(pick)).chain(std::iter::once((h.x + h.w, bottom)))
        };
        c.clipped(h.x, h.y, h.w, h.h, || {
            c.color(SCREEN);
            c.rect(h.x, h.y, h.w, h.h);
            c.fill();
            c.color(GRID);
            for d in [0.0, -20.0, -40.0, -60.0, -80.0] {
                c.line(h.x, db_y(d), h.x + h.w, db_y(d), 1.0);
            }
            // What arrives, with what gets through on top of it.
            c.polyline(area(|k| k.input));
            c.color_a(SLATE, 0.6);
            c.fill();
            c.polyline(area(|k| k.output));
            c.gradient(h.y, bottom, (ACCENT, 0.75), (ACCENT, 0.18));
            c.fill();
            c.polyline(trace(|k| k.output));
            c.color(ACCENT);
            c.stroke(1.4);
            if self.plugin != Plugin::Tape && self.ids().external.is_some_and(|i| self.shared.on(i)) {
                c.polyline(trace(|k| k.key));
                c.color_a(TEXT, 0.7);
                c.stroke(1.0);
            }
            // Reduction hangs from the top; boost rises from the bottom.
            c.polyline(self.history.iter().enumerate().map(|(i, k)| {
                let g = k.gain as f64;
                (h.x + i as f64 + 0.5, db_y(if upward { g - DB_RANGE } else { g }))
            }));
            c.color(AMBER);
            c.stroke(1.6);

            if matches!(self.plugin, Plugin::Tape | Plugin::Pop) {
                return;
            }
            if self.plugin == Plugin::Limiter && self.shared.on(limiter::CEILING_ON) {
                let y = db_y(self.shared.plain(limiter::CEILING));
                c.color_a(TEXT, 0.6);
                c.line(h.x, y, h.x + h.w, y, 1.0);
            }
            let t = self.shared.plain(self.ids().threshold);
            let (y, close) = (db_y(t), t - self.hysteresis());
            if t - close > 0.5 && close > -DB_RANGE {
                c.color_a(CORAL, 0.55);
                c.dash(&[2.0, 5.0]);
                c.line(h.x, db_y(close), h.x + h.w, db_y(close), 1.0);
            }
            c.color(CORAL);
            c.dash(&[7.0, 4.0]);
            c.line(h.x, y, h.x + h.w, y, 1.6);
            c.dash(&[]);
            let above = y > h.y + 26.0;
            let ty = if above { y - 6.0 } else { y + 16.0 };
            let label = format!("{} {t:.1}", if self.plugin == Plugin::Clip { "CEILING" } else { "THRESHOLD" });
            c.color_a(SCREEN, 0.7);
            c.rounded(h.x + 12.0, ty - 11.0, 112.0, 14.0, 3.0);
            c.fill();
            c.color(CORAL);
            c.text(h.x + 16.0, ty, 12.0, true, Align::Left, &label);
        });
    }

    fn draw_curve(&self, c: &Canvas) {
        let r = CURVE;
        c.clipped(r.x, r.y, r.w, r.h, || {
            c.color(SCREEN);
            c.rect(r.x, r.y, r.w, r.h);
            c.fill();
            c.color(GRID);
            for d in [0.0, -20.0, -40.0, -60.0, -80.0] {
                c.line(r.x, db_y(d), r.x + r.w, db_y(d), 1.0);
                c.line(db_x(d), r.y, db_x(d), r.y + r.h, 1.0);
            }
            c.dash(&[2.0, 4.0]);
            c.color(SLATE);
            c.line(db_x(-DB_RANGE), db_y(-DB_RANGE), db_x(0.0), db_y(0.0), 1.0);
            c.dash(&[]);
            let slope = db_y(-1.0) - db_y(0.0);
            let plot = |curve: Box<dyn Fn(f32) -> f32>| {
                (0..=220).filter_map(move |i| {
                    let l = i as f64 / 220.0 * DB_RANGE - DB_RANGE;
                    let out = l + curve(l as f32) as f64;
                    // Leave the part below the floor undrawn rather than smearing it along the edge.
                    (out > -DB_RANGE - 4.0).then(|| (db_x(l), db_y(0.0) - out * slope))
                })
            };
            let hysteresis = self.hysteresis() as f32;
            if hysteresis > 0.25 {
                c.color_a(ACCENT, 0.4);
                c.polyline(plot(self.curve(-hysteresis)));
                c.stroke(1.2);
            }
            if self.plugin != Plugin::Tape {
                let tx = db_x(self.shared.plain(self.ids().threshold));
                c.color(CORAL);
                c.dash(&[7.0, 4.0]);
                c.line(tx, r.y, tx, r.y + r.h, 1.2);
                c.dash(&[]);
            }
            c.color(ACCENT);
            c.polyline(plot(self.curve(0.0)));
            c.stroke(2.4);
            if self.live.key > -DB_RANGE as f32 {
                let (l, g) = (self.live.key as f64, self.live.gain as f64);
                c.color(AMBER);
                c.circle(db_x(l), db_y(l + g), 5.0);
                c.fill();
            }
        });
    }

    fn draw_meters(&self, c: &Canvas) {
        let (top, height) = (110.0, 168.0);
        let gain = self.meters.gain as f64;
        let part = |d: f64| ((d + DB_RANGE) / DB_RANGE).clamp(0.0, 1.0);
        let heat = |t: f64| {
            let d = t * DB_RANGE - DB_RANGE;
            if d > -3.0 { CORAL } else if d > -18.0 { AMBER } else { ACCENT }
        };
        for (i, name) in ["IN", "GAIN", "OUT"].iter().enumerate() {
            let x = 22.0 + i as f64 * 42.0;
            let value = [self.holds[0].0, gain, self.holds[1].0][i];
            if i == 1 {
                let len = (gain.abs() / DB_RANGE).min(1.0);
                let (lo, hi) = if gain > 0.0 { (0.0, len) } else { (1.0 - len, 1.0) };
                lcd::bar(c, x, top, 36.0, height, lo, hi, None, |_| AMBER);
            } else {
                let level = if i == 0 { self.meters.input } else { self.meters.output };
                let hold = (value > -DB_RANGE).then(|| part(value));
                lcd::bar(c, x, top, 36.0, height, 0.0, part(level as f64), hold, heat);
            }
            let color = if i == 1 { AMBER } else { TEXT };
            let text = if value <= -DB_RANGE { "\u{2013}".to_string() } else { format!("{:.0}", value.round() + 0.0) };
            c.color(color);
            c.text(x + 18.0, 100.0, 12.5, true, Align::Center, &text);
            c.color(LABEL);
            c.text(x + 18.0, top + height + 17.0, 10.5, false, Align::Center, name);
        }
    }
}

pub fn panel(c: &Canvas, a: Rect, fill: Rgb, edge: Rgb) {
    c.rounded(a.x + 0.5, a.y + 0.5, a.w - 1.0, a.h - 1.0, 6.0);
    // A slight sheen from the top, as on the cover glass of an LCD
    let lift = |c: Rgb| c + 0x060607;
    c.gradient(a.y, a.y + a.h, (lift(fill), 1.0), (fill, 1.0));
    c.fill();
    c.color(edge);
    c.rounded(a.x + 0.5, a.y + 0.5, a.w - 1.0, a.h - 1.0, 6.0);
    c.stroke(1.0);
}

pub fn card(c: &Canvas, a: Rect, title: &str) {
    panel(c, a, CARD, BORDER);
    c.color(LABEL);
    c.text(a.x + 12.0, a.y + 19.0, 11.0, false, Align::Left, &title.to_uppercase());
}

pub fn pill(c: &Canvas, a: Rect, label: &str, on: bool, hot: bool, alert: bool) {
    let color = if alert { CORAL } else { ACCENT };
    c.color_a(if on { color } else { TRACK }, if on { 0.28 } else { 1.0 });
    c.rounded(a.x + 0.5, a.y + 0.5, a.w - 1.0, a.h - 1.0, 4.0);
    c.fill();
    c.color(if on { color } else if hot { SLATE } else { BORDER });
    c.rounded(a.x + 0.5, a.y + 0.5, a.w - 1.0, a.h - 1.0, 4.0);
    c.stroke(1.0);
    c.color(if on { color } else { 0xb4bac6 });
    c.text(a.x + a.w / 2.0, a.y + a.h / 2.0 + 4.0, if a.w < 50.0 { 10.5 } else { 11.5 }, false, Align::Center, &label.to_uppercase());
}

/// Window background and title bar.
pub fn draw_frame(c: &Canvas, w: f64, h: f64, first: &str, second: &str) {
    c.color(BACK);
    c.rect(0.0, 0.0, w, h);
    c.fill();
    c.color(BAR);
    c.rect(0.0, 0.0, w, 46.0);
    c.fill();
    c.color(BORDER);
    c.rect(0.0, 46.0, w, 1.0);
    c.fill();
    logo(c, 23.0, first, second);
}

/// The badge and the plugin's name, centred on `y`.
pub fn logo(c: &Canvas, y: f64, first: &str, second: &str) {
    c.color_a(ACCENT, 0.18);
    c.circle(25.0, y, 11.0);
    c.fill();
    c.color(ACCENT);
    // A gate: tall bars, a gap, tall bars
    for (x, half) in [(19.0, 3.0), (22.0, 6.0), (28.0, 6.0), (31.0, 3.0)] {
        c.line(x, y - half, x, y + half, 1.8);
    }
    let width = c.text(44.0, y + 6.0, 17.0, false, Align::Left, first);
    c.color(TEXT);
    c.text(50.0 + width, y + 6.0, 17.0, false, Align::Left, second);
}
