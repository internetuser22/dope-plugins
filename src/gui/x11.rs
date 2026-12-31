//! The window under X11. Uses its own display connection, driven by the host's timer.
#![allow(non_upper_case_globals)] // Xlib event names in patterns

use super::bar::Key;
use super::{Canvas, Face, Kind, Panel, Shared};
use std::ptr::{null_mut, NonNull};
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering::*};
use std::sync::Arc;
use x11_dl::{keysym, xlib::*};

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

pub struct Gui {
    x: Xlib,
    display: *mut Display,
    window: Window,
    gc: GC,
    face: Face,
    /// Whether we hold the keyboard, and who had it before.
    keyboard: Option<(Window, i32)>,
    visible: bool,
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
            face: Face::new(kind, shared, notify),
            keyboard: None,
            visible: false,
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
        self.face.size
    }
    pub fn set_scale(&mut self, scale: f64) {
        let (w, h) = self.face.scaled(scale);
        self.set_size(w, h);
    }
    pub fn set_size(&mut self, w: u32, h: u32) -> bool {
        let fits = self.face.resize(w, h);
        if fits && self.window != 0 {
            self.guarded(|g| unsafe {
                (g.x.XResizeWindow)(g.display, g.window, w, h);
            });
        }
        fits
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
                g.display, parent, 0, 0, g.face.size.0, g.face.size.1, 0, 24, InputOutput as u32, info.visual,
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
                match e.get_type() {
                    Expose => exposed = true,
                    DestroyNotify => {
                        self.window = 0;
                        return;
                    }
                    ButtonPress => {
                        let b = e.button;
                        let fine = b.state & ShiftMask != 0;
                        match b.button {
                            1 => self.face.press(b.x, b.y, b.time as u32),
                            4 => self.face.wheel(b.x, b.y, 1.0, fine),
                            5 => self.face.wheel(b.x, b.y, -1.0, fine),
                            _ => {}
                        }
                    }
                    ButtonRelease if e.button.button == 1 => self.face.bar.release(),
                    MotionNotify => {
                        let m = e.motion;
                        self.face.motion(m.x, m.y, m.state & ShiftMask != 0);
                    }
                    KeyPress if self.face.bar.typing() => {
                        if let Some(key) = self.key(&mut e.key) {
                            self.face.bar.key(key);
                        }
                    }
                    LeaveNotify => self.face.bar.leave(),
                    _ => {}
                }
            }
        }
        self.hold_keyboard(self.face.bar.typing() && self.visible);
        if !self.visible {
            return;
        }
        if let Some((y0, y1)) = self.face.draw(exposed) {
            if let Some(canvas) = &self.face.canvas {
                unsafe { put(&self.x, self.display, self.window, self.gc, canvas, y0, y1) }
            }
        }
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
    canvas.with_pixels(|data| {
    let visual = (x.XDefaultVisual)(display, (x.XDefaultScreen)(display));
    let image = (x.XCreateImage)(display, visual, 24, ZPixmap, 0, data.as_mut_ptr() as *mut _, w, h, 32, w as i32 * 4);
    if image.is_null() {
        return;
    }
    // The pixels are native-endian; tell Xlib so it can swap if the server differs.
    (*image).byte_order = if cfg!(target_endian = "little") { LSBFirst } else { MSBFirst };
    (*image).red_mask = 0xff0000;
    (*image).green_mask = 0xff00;
    (*image).blue_mask = 0xff;
    let y = y0 as i32;
    (x.XPutImage)(display, window, gc, image, 0, y, 0, y, w, y1 - y0);
    (*image).data = null_mut(); // owned by the canvas
    (x.XDestroyImage)(image);
    })
}

impl Drop for Gui {
    fn drop(&mut self) {
        self.face.bar.release();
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
