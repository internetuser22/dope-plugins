//! X11 window embedding. Uses its own display connection, driven by the host's timer.
#![allow(non_upper_case_globals)] // Xlib event names in patterns

mod align;
mod bar;
pub mod cairo;
mod chain;
pub mod lcd;
mod port;
mod spectrum;
pub mod tube;
pub mod view;

use crate::plugin::Kind;
use crate::shared::Shared;
use crate::presets::Store;
use bar::{Bar, Key};
use cairo::Canvas;
use std::ptr::{null_mut, NonNull};
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering::*};
use std::sync::Arc;
use view::View;
use x11_dl::{keysym, xlib::*};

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

// Xlib's default error handler exits the process. A host may destroy our parent window at any
// time, so while we talk to our own connection its errors must be ignored, not fatal.
type Handler = unsafe extern "C" fn(*mut Display, *mut XErrorEvent) -> i32;
static OUR_DISPLAY: AtomicPtr<Display> = AtomicPtr::new(null_mut());
static PREVIOUS: AtomicUsize = AtomicUsize::new(0);

unsafe extern "C" fn on_x_error(display: *mut Display, event: *mut XErrorEvent) -> i32 {
    if display == OUR_DISPLAY.load(Acquire) {
        return 0;
    }
    match PREVIOUS.load(Acquire) {
        0 => 0,
        f => std::mem::transmute::<usize, Handler>(f)(display, event),
    }
}

/// What the window shows and passes mouse events to, in logical coordinates.
pub(crate) trait Panel {
    fn press(&mut self, x: f64, y: f64, double: bool);
    fn motion(&mut self, x: f64, y: f64, fine: bool);
    fn release(&mut self);
    fn leave(&mut self);
    fn wheel(&mut self, x: f64, y: f64, steps: f64, fine: bool);
    /// Redraw what changed; returns the touched vertical span.
    fn draw(&mut self, c: &Canvas, everything: bool) -> Option<(f64, f64)>;
}

fn panel(kind: Kind, shared: Arc<Shared>, notify: Box<dyn Fn()>) -> Bar {
    let port = port::Port::new(shared.clone(), notify.into());
    let panel: Box<dyn Panel> =
        if kind == Kind::Chain { Box::new(chain::ChainView::new(port)) } else { Box::new(View::new(kind, port)) };
    Bar::new(shared, Store::new(kind.name(), kind.defs()), panel, base_size(kind))
}

pub struct Gui {
    x: Xlib,
    display: *mut Display,
    window: Window,
    gc: GC,
    base: (f64, f64),
    size: (u32, u32),
    canvas: Option<Canvas>,
    view: Bar,
    /// Whether we hold the keyboard, and who had it before.
    keyboard: Option<(Window, i32)>,
    visible: bool,
    last_click: (u64, f64, f64),
    /// Ticks to sit out, so large windows on slow machines do not hog the host's main thread.
    rest: u32,
}

impl Gui {
    pub fn new(kind: Kind, shared: Arc<Shared>, notify: Box<dyn Fn()>) -> Option<Self> {
        let x = Xlib::open().ok()?;
        let display = unsafe { (x.XOpenDisplay)(std::ptr::null()) };
        NonNull::new(display)?;
        Some(Self {
            x,
            display,
            window: 0,
            gc: null_mut(),
            base: base_size(kind),
            size: (base_size(kind).0 as u32, base_size(kind).1 as u32),
            canvas: None,
            view: panel(kind, shared, notify),
            keyboard: None,
            visible: false,
            last_click: (0, 0.0, 0.0),
            rest: 0,
        })
    }

    /// Run `f` with X errors on our connection silenced.
    fn guarded<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        unsafe {
            OUR_DISPLAY.store(self.display, Release);
            let previous = (self.x.XSetErrorHandler)(Some(on_x_error));
            PREVIOUS.store(previous.map_or(0, |f| f as usize), Release);
            let r = f(self);
            (self.x.XSync)(self.display, 0);
            (self.x.XSetErrorHandler)(previous);
            OUR_DISPLAY.store(null_mut(), Release);
            r
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }
    pub fn set_scale(&mut self, scale: f64) {
        self.set_size((self.base.0 * scale).round() as u32, (self.base.1 * scale).round() as u32);
    }
    pub fn set_size(&mut self, w: u32, h: u32) -> bool {
        if w == 0 || h == 0 || w > 16384 || h > 16384 {
            return false;
        }
        self.size = (w, h);
        self.canvas = None;
        if self.window != 0 {
            self.guarded(|g| unsafe {
                (g.x.XResizeWindow)(g.display, g.window, w, h);
            });
        }
        true
    }
    fn scale(&self) -> f64 {
        (self.size.0 as f64 / self.base.0).min(self.size.1 as f64 / self.base.1)
    }

    pub fn attach(&mut self, parent: Window) -> bool {
        if self.window != 0 {
            return false;
        }
        self.guarded(|g| unsafe {
            let x = &g.x;
            let screen = (x.XDefaultScreen)(g.display);
            // Pin a plain 24-bit visual: the parent may be 32-bit ARGB, and our image is not.
            let mut info: XVisualInfo = std::mem::zeroed();
            if (x.XMatchVisualInfo)(g.display, screen, 24, TrueColor, &mut info) == 0 {
                return false;
            }
            let mut attr: XSetWindowAttributes = std::mem::zeroed();
            attr.colormap = (x.XCreateColormap)(g.display, (x.XRootWindow)(g.display, screen), info.visual, AllocNone);
            attr.event_mask = ExposureMask
                | ButtonPressMask
                | ButtonReleaseMask
                | PointerMotionMask
                | LeaveWindowMask
                | KeyPressMask
                | StructureNotifyMask;
            g.window = (x.XCreateWindow)(
                g.display, parent, 0, 0, g.size.0, g.size.1, 0, 24, InputOutput as u32, info.visual,
                CWBorderPixel | CWColormap | CWEventMask, &mut attr,
            );
            g.gc = (x.XCreateGC)(g.display, g.window, 0, null_mut());
            (x.XMapWindow)(g.display, g.window);
            g.visible = true;
            true
        })
    }
    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        if self.window != 0 {
            self.guarded(|g| unsafe {
                if visible {
                    (g.x.XMapWindow)(g.display, g.window);
                } else {
                    (g.x.XUnmapWindow)(g.display, g.window);
                }
            });
        }
    }

    pub fn tick(&mut self) {
        if self.window != 0 {
            self.guarded(|g| g.run());
        }
    }

    fn run(&mut self) {
        let mut exposed = false;
        unsafe {
            while (self.x.XPending)(self.display) > 0 {
                let mut e: XEvent = std::mem::zeroed();
                (self.x.XNextEvent)(self.display, &mut e);
                let s = self.scale();
                match e.get_type() {
                    Expose => exposed = true,
                    DestroyNotify => {
                        self.window = 0;
                        return;
                    }
                    ButtonPress => {
                        let b = e.button;
                        let (x, y) = (b.x as f64 / s, b.y as f64 / s);
                        let fine = b.state & ShiftMask != 0;
                        match b.button {
                            1 => {
                                let (t, px, py) = self.last_click;
                                let double = b.time.wrapping_sub(t) < 350 && (x - px).hypot(y - py) < 5.0;
                                self.last_click = if double { (0, 0.0, 0.0) } else { (b.time, x, y) };
                                self.view.press(x, y, double);
                            }
                            4 => self.view.wheel(x, y, 1.0, fine),
                            5 => self.view.wheel(x, y, -1.0, fine),
                            _ => {}
                        }
                    }
                    ButtonRelease if e.button.button == 1 => self.view.release(),
                    MotionNotify => {
                        let m = e.motion;
                        self.view.motion(m.x as f64 / s, m.y as f64 / s, m.state & ShiftMask != 0);
                    }
                    KeyPress if self.view.typing() => {
                        if let Some(key) = self.key(&mut e.key) {
                            self.view.key(key);
                        }
                    }
                    LeaveNotify => self.view.leave(),
                    _ => {}
                }
            }
        }
        self.hold_keyboard(self.view.typing() && self.visible);
        if !self.visible {
            return;
        }
        if self.rest > 0 && !exposed {
            self.rest -= 1;
            return;
        }
        let started = std::time::Instant::now();
        let fresh = self.canvas.is_none();
        if fresh {
            self.canvas = Canvas::new(self.size.0, self.size.1, self.scale());
        }
        let Some(canvas) = &self.canvas else { return };
        if let Some((y0, y1)) = self.view.draw(canvas, fresh) {
            let s = self.scale();
            self.blit((y0 * s).floor() as u32, ((y1 * s).ceil() as u32).min(self.size.1));
        }
        if exposed || fresh {
            self.blit(0, self.size.1);
        }
        self.rest = (started.elapsed().as_millis() / 7).min(5) as u32;
    }

    unsafe fn key(&self, e: &mut XKeyEvent) -> Option<Key> {
        let (mut text, mut sym) = ([0u8; 8], 0);
        let n = (self.x.XLookupString)(e, text.as_mut_ptr() as *mut _, 8, &mut sym, null_mut());
        match sym as u32 {
            keysym::XK_Return | keysym::XK_KP_Enter => return Some(Key::Enter),
            keysym::XK_Escape => return Some(Key::Escape),
            keysym::XK_BackSpace | keysym::XK_Delete => return Some(Key::Erase),
            _ => {}
        }
        // Latin-1, whose codes are also those of Unicode
        let c = text[0] as char;
        (n == 1 && !c.is_control() && e.state & (ControlMask | Mod1Mask | Mod4Mask) == 0).then_some(Key::Text(c))
    }
    /// Take the keyboard while a name is typed, and give it back afterwards.
    fn hold_keyboard(&mut self, wanted: bool) {
        unsafe {
            if wanted && self.keyboard.is_none() {
                let (mut who, mut revert) = (0, 0);
                (self.x.XGetInputFocus)(self.display, &mut who, &mut revert);
                self.keyboard = Some((who, revert));
                (self.x.XSetInputFocus)(self.display, self.window, RevertToParent, CurrentTime);
            } else if !wanted {
                if let Some((who, revert)) = self.keyboard.take() {
                    // Unless the user has moved on to another window already
                    let (mut now, mut to) = (0, 0);
                    (self.x.XGetInputFocus)(self.display, &mut now, &mut to);
                    if now == self.window {
                        (self.x.XSetInputFocus)(self.display, who, revert, CurrentTime);
                    }
                }
            }
        }
    }

    fn blit(&self, y0: u32, y1: u32) {
        if let Some(canvas) = &self.canvas {
            unsafe { put(&self.x, self.display, self.window, self.gc, canvas, y0, y1) }
        }
    }
}

/// Copy rows `y0..y1` of the canvas to a 24-bit window.
///
/// # Safety
/// The display, window and GC must be valid and belong together.
pub unsafe fn put(x: &Xlib, display: *mut Display, window: Window, gc: GC, canvas: &Canvas, y0: u32, y1: u32) {
    if y1 <= y0 {
        return;
    }
    let (w, h) = canvas.size;
    let (data, stride) = canvas.pixels();
    let visual = (x.XDefaultVisual)(display, (x.XDefaultScreen)(display));
    let image = (x.XCreateImage)(display, visual, 24, ZPixmap, 0, data as *mut _, w, h, 32, stride);
    if image.is_null() {
        return;
    }
    // Cairo's RGB24 is native-endian; tell Xlib so it can swap if the server differs.
    (*image).byte_order = if cfg!(target_endian = "little") { LSBFirst } else { MSBFirst };
    (*image).red_mask = 0xff0000;
    (*image).green_mask = 0xff00;
    (*image).blue_mask = 0xff;
    let y = y0 as i32;
    (x.XPutImage)(display, window, gc, image, 0, y, 0, y, w, y1 - y0);
    (*image).data = null_mut(); // owned by Cairo
    (x.XDestroyImage)(image);
}

impl Drop for Gui {
    fn drop(&mut self) {
        self.view.release();
        self.guarded(|g| unsafe {
            g.hold_keyboard(false);
            if !g.gc.is_null() {
                (g.x.XFreeGC)(g.display, g.gc);
            }
            if g.window != 0 {
                (g.x.XDestroyWindow)(g.display, g.window);
            }
        });
        unsafe { (self.x.XCloseDisplay)(self.display) };
    }
}
