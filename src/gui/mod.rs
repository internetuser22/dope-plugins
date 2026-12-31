//! What all windows share. The system's part is in `x11`, `win32` and `mac`.

mod align;
mod bar;
pub mod canvas;
mod chain;
pub mod lcd;
mod port;
mod spectrum;
mod typed;
pub mod tube;
pub mod view;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(windows)]
mod win32;
#[cfg(target_os = "linux")]
mod x11;

use crate::plugin::Kind;
use crate::shared::Shared;
use crate::presets::Store;
use bar::Bar;
use canvas::Canvas;
use std::sync::Arc;
use view::View;
#[cfg(target_os = "macos")]
pub use mac::Gui;
#[cfg(windows)]
pub use win32::Gui;
#[cfg(target_os = "linux")]
pub use x11::{put, Gui};

const WIDTH: f64 = 960.0;
const HEIGHT: f64 = 604.0;
const MIN_SCALE: f64 = 0.7;
const MAX_SCALE: f64 = 4.0;

/// Unscaled window size.
pub fn base_size(kind: Kind) -> (f64, f64) {
    let (w, h) = match kind {
        Kind::Align => (align::WIDTH, align::HEIGHT),
        Kind::Chain => (WIDTH, HEIGHT + chain::STRIP),
        _ => (WIDTH, HEIGHT),
    };
    (w, h + bar::BAR_HEIGHT)
}

/// Nearest supported size with the right proportions that fits in `w` x `h`.
pub fn fit(kind: Kind, w: u32, h: u32) -> (u32, u32) {
    let (bw, bh) = base_size(kind);
    let s = (w as f64 / bw).min(h as f64 / bh).clamp(MIN_SCALE, MAX_SCALE);
    ((bw * s).round() as u32, (bh * s).round() as u32)
}

/// What the window shows and passes mouse events to, in logical coordinates.
pub(crate) trait Panel {
    fn press(&mut self, x: f64, y: f64, double: bool);
    fn motion(&mut self, x: f64, y: f64, fine: bool);
    fn release(&mut self);
    fn leave(&mut self);
    fn wheel(&mut self, x: f64, y: f64, steps: f64, fine: bool);
    /// Whether a value is being typed, for which it needs the keyboard.
    fn typing(&self) -> bool;
    fn key(&mut self, key: bar::Key);
    /// Stop typing, and take what is there if it makes sense.
    fn settle(&mut self);
    /// Redraw what changed; returns the touched vertical span.
    fn draw(&mut self, c: &Canvas, everything: bool) -> Option<(f64, f64)>;
}

/// What happened in the window since the last tick, in the system's own units of length.
#[cfg(not(target_os = "linux"))]
enum Event {
    /// The time is in milliseconds.
    Press(f64, f64, u32),
    Move(f64, f64, bool),
    /// `NOTCH` is one step of an ordinary wheel.
    Wheel(f64, f64, i32, bool),
    Release,
    Leave,
    Key(bar::Key),
}
#[cfg(not(target_os = "linux"))]
const NOTCH: i32 = 120;

/// The contents of a window, whatever system it is on. Positions and sizes are in pixels.
struct Face {
    base: (f64, f64),
    size: (u32, u32),
    canvas: Option<Canvas>,
    bar: Bar,
    /// When, in milliseconds, and where
    last_click: Option<(u32, f64, f64)>,
    /// What is left of the wheel's turns after whole notches
    #[cfg(not(target_os = "linux"))]
    turned: i32,
    /// Ticks to sit out, so large windows on slow machines do not hog the host's main thread.
    rest: u32,
}

impl Face {
    fn new(kind: Kind, shared: Arc<Shared>, notify: Box<dyn Fn()>) -> Self {
        let base = base_size(kind);
        Self {
            base,
            size: (base.0 as u32, base.1 as u32),
            canvas: None,
            bar: panel(kind, shared, notify),
            last_click: None,
            #[cfg(not(target_os = "linux"))]
            turned: 0,
            rest: 0,
        }
    }
    fn scaled(&self, scale: f64) -> (u32, u32) {
        ((self.base.0 * scale).round() as u32, (self.base.1 * scale).round() as u32)
    }
    fn resize(&mut self, w: u32, h: u32) -> bool {
        if w == 0 || h == 0 || w > 16384 || h > 16384 {
            return false;
        }
        self.size = (w, h);
        self.canvas = None;
        true
    }
    fn scale(&self) -> f64 {
        (self.size.0 as f64 / self.base.0).min(self.size.1 as f64 / self.base.1)
    }
    /// `ratio` turns the events' lengths into pixels.
    #[cfg(not(target_os = "linux"))]
    fn handle(&mut self, events: Vec<Event>, ratio: f64) {
        let pixel = |v: f64| (v * ratio).round() as i32;
        for e in events {
            match e {
                Event::Press(x, y, time) => self.press(pixel(x), pixel(y), time),
                Event::Move(x, y, fine) => self.motion(pixel(x), pixel(y), fine),
                Event::Wheel(x, y, by, fine) => {
                    self.turned += by;
                    let notches = self.turned / NOTCH;
                    self.turned -= notches * NOTCH;
                    for _ in 0..notches.abs().min(20) {
                        self.wheel(pixel(x), pixel(y), notches.signum() as f64, fine);
                    }
                }
                Event::Release => self.bar.release(),
                Event::Leave => self.bar.leave(),
                Event::Key(key) if self.bar.typing() => self.bar.key(key),
                Event::Key(_) => {}
            }
        }
    }
    fn at(&self, x: i32, y: i32) -> (f64, f64) {
        (x as f64 / self.scale(), y as f64 / self.scale())
    }
    fn press(&mut self, x: i32, y: i32, time: u32) {
        let (x, y) = self.at(x, y);
        let double = self.last_click.is_some_and(|(t, px, py)| time.wrapping_sub(t) < 350 && (x - px).hypot(y - py) < 5.0);
        self.last_click = (!double).then_some((time, x, y));
        self.bar.press(x, y, double);
    }
    fn motion(&mut self, x: i32, y: i32, fine: bool) {
        let (x, y) = self.at(x, y);
        self.bar.motion(x, y, fine);
    }
    fn wheel(&mut self, x: i32, y: i32, steps: f64, fine: bool) {
        let (x, y) = self.at(x, y);
        self.bar.wheel(x, y, steps, fine);
    }
    /// Draw what is new; returns the rows to show. All of them if the window lost its picture.
    fn draw(&mut self, exposed: bool) -> Option<(u32, u32)> {
        if self.rest > 0 && !exposed {
            self.rest -= 1;
            return None;
        }
        let started = std::time::Instant::now();
        let fresh = self.canvas.is_none();
        if fresh {
            self.canvas = Canvas::new(self.size.0, self.size.1, self.scale());
        }
        let touched = self.bar.draw(self.canvas.as_ref()?, fresh);
        self.rest = (started.elapsed().as_millis() / 7).min(5) as u32;
        if exposed || fresh {
            return Some((0, self.size.1));
        }
        let s = self.scale();
        touched.map(|(y0, y1)| ((y0 * s).floor() as u32, ((y1 * s).ceil() as u32).min(self.size.1)))
    }
}

fn panel(kind: Kind, shared: Arc<Shared>, notify: Box<dyn Fn()>) -> Bar {
    let port = port::Port::new(shared.clone(), notify.into());
    let panel: Box<dyn Panel> =
        if kind == Kind::Chain { Box::new(chain::ChainView::new(port)) } else { Box::new(View::new(kind, port)) };
    Bar::new(shared, Store::new(kind.name(), kind.defs()), panel, base_size(kind))
}
