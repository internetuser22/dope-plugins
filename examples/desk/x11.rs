//! The host's window under X11, and synthetic input for the plugin's.
use crate::{Key, Mouse};
use clap_sys::ext::gui::*;
use std::cell::Cell;
use std::ffi::CStr;
use std::ptr::{null, null_mut};
use x11_dl::{keysym::*, xlib::*};

pub const API: &CStr = CLAP_WINDOW_API_X11;

pub struct Desk { x: Xlib, d: *mut Display, parent: Window, child: Cell<Window> }

impl Desk {
    pub unsafe fn new(w: u32, h: u32) -> Self {
        let x = Xlib::open().unwrap();
        let d = (x.XOpenDisplay)(null());
        assert!(!d.is_null(), "no X display");
        let parent = (x.XCreateSimpleWindow)(d, (x.XDefaultRootWindow)(d), 0, 0, w, h, 0, 0, 0);
        (x.XMapWindow)(d, parent);
        (x.XSync)(d, 0);
        Self { x, d, parent, child: Cell::new(0) }
    }
    pub fn handle(&self) -> clap_window_handle { clap_window_handle { x11: self.parent } }
    pub unsafe fn find_child(&self) {
        let (mut root, mut par, mut kids, mut n) = (0, 0, null_mut(), 0);
        (self.x.XQueryTree)(self.d, self.parent, &mut root, &mut par, &mut kids, &mut n);
        assert_eq!(n, 1);
        self.child.set(*kids);
    }
    pub unsafe fn pump(&self) {}
    pub unsafe fn mouse(&self, kind: Mouse, x: i32, y: i32, button: u32, time: u64) {
        let (d, window) = (self.d, self.child.get());
        let mut e: XEvent = std::mem::zeroed();
        if kind == Mouse::Move {
            e.motion = XMotionEvent { type_: MotionNotify, serial: 0, send_event: 1, display: d, window, root: 0, subwindow: 0, time, x, y, x_root: 0, y_root: 0, state: 0, is_hint: 0, same_screen: 1 };
        } else {
            let type_ = if kind == Mouse::Press { ButtonPress } else { ButtonRelease };
            e.button = XButtonEvent { type_, serial: 0, send_event: 1, display: d, window, root: 0, subwindow: 0, time, x, y, x_root: 0, y_root: 0, state: 0, button, same_screen: 1 };
        }
        self.send(e);
    }
    pub unsafe fn key(&self, key: Key) {
        let (sym, shift) = match key {
            Key::Char(c) => (c.to_ascii_lowercase() as u32, c.is_ascii_uppercase()),
            Key::Erase => (XK_BackSpace, false),
            Key::Enter => (XK_Return, false),
            Key::Escape => (XK_Escape, false),
        };
        let mut e: XEvent = std::mem::zeroed();
        let keycode = (self.x.XKeysymToKeycode)(self.d, sym as u64) as u32;
        e.key = XKeyEvent { type_: KeyPress, serial: 0, send_event: 1, display: self.d, window: self.child.get(), root: 0, subwindow: 0, time: 0, x: 0, y: 0, x_root: 0, y_root: 0, state: shift as u32, keycode, same_screen: 1 };
        self.send(e);
    }
    unsafe fn send(&self, mut e: XEvent) {
        (self.x.XSendEvent)(self.d, self.child.get(), 0, 0, &mut e);
        (self.x.XFlush)(self.d);
    }
    pub fn shot(&self, path: &str) {
        let ok = std::process::Command::new("import").args(["-window", &self.parent.to_string(), &format!("{path}.png")]).status();
        assert!(ok.unwrap().success());
    }
    pub unsafe fn resize(&self, w: u32, h: u32) {
        (self.x.XResizeWindow)(self.d, self.parent, w, h);
        (self.x.XSync)(self.d, 0);
    }
    pub unsafe fn destroy(&self) {
        (self.x.XDestroyWindow)(self.d, self.parent);
        (self.x.XSync)(self.d, 0);
    }
}
