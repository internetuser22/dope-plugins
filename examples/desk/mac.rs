//! The host's window under macOS, and synthetic input for the plugin's: the view's methods are called
//! with an event made up here. Pictures are of what the view's layer holds, not of the screen.
use crate::{Key, Mouse};
use clap_sys::ext::gui::*;
use std::cell::Cell;
use std::ffi::{c_char, c_void, CStr};
use std::ptr::null_mut;
use std::sync::Mutex;

pub const API: &CStr = CLAP_WINDOW_API_COCOA;

type Id = *mut c_void;
type Sel = *const c_void;
#[repr(C)]
#[derive(Clone, Copy)]
struct Point { x: f64, y: f64 }
#[repr(C)]
#[derive(Clone, Copy)]
struct Frame { at: Point, size: Point }

#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn objc_allocateClassPair(parent: Id, name: *const c_char, extra: usize) -> Id;
    fn objc_registerClassPair(class: Id);
    fn class_addMethod(class: Id, name: Sel, f: *const c_void, types: *const c_char) -> bool;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn objc_msgSend();
}
#[link(name = "AppKit", kind = "framework")]
extern "C" {}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFRunLoopDefaultMode: *const c_void;
    fn CFRunLoopRunInMode(mode: *const c_void, seconds: f64, once: bool) -> i32;
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
    fn CFRelease(o: *const c_void);
}
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGImageGetDataProvider(image: Id) -> *const c_void;
    fn CGDataProviderCopyData(provider: *const c_void) -> *const c_void;
    fn CGImageGetWidth(image: Id) -> usize;
    fn CGImageGetHeight(image: Id) -> usize;
}

macro_rules! send {
    ($back:ty, $to:expr, $name:literal $(, $type:ty = $value:expr)*) => {{
        let f: unsafe extern "C" fn(Id, Sel $(, $type)*) -> $back = std::mem::transmute(objc_msgSend as *const c_void);
        f($to, sel_registerName($name.as_ptr()) $(, $value)*)
    }};
}

/// The one event there is, as the methods of its class tell it
#[derive(Clone, Copy)]
struct Event { at: Point, time: f64, scroll: f64, code: u16, text: [u8; 8] }
const NOTHING: Event = Event { at: Point { x: 0.0, y: 0.0 }, time: 0.0, scroll: 0.0, code: 0, text: [0; 8] };
static EVENT: Mutex<Event> = Mutex::new(NOTHING);

fn event() -> Event { *EVENT.lock().unwrap() }
extern "C" fn location(_: Id, _: Sel) -> Point { event().at }
extern "C" fn timestamp(_: Id, _: Sel) -> f64 { event().time }
extern "C" fn flags(_: Id, _: Sel) -> usize { 0 }
extern "C" fn scroll(_: Id, _: Sel) -> f64 { event().scroll }
extern "C" fn precise(_: Id, _: Sel) -> bool { false }
extern "C" fn code(_: Id, _: Sel) -> u16 { event().code }
unsafe extern "C" fn characters(_: Id, _: Sel) -> Id {
    let text = event().text;
    send!(Id, objc_getClass(c"NSString".as_ptr()), c"stringWithUTF8String:", *const c_char = text.as_ptr() as *const c_char)
}

pub struct Desk { window: Id, parent: Id, child: Cell<Id>, event: Id }

impl Desk {
    pub unsafe fn new(w: u32, h: u32) -> Self {
        let class = |name: &CStr| objc_getClass(name.as_ptr());
        send!(Id, class(c"NSApplication"), c"sharedApplication");
        let frame = Frame { at: Point { x: 0.0, y: 0.0 }, size: Point { x: w as f64, y: h as f64 } };
        let window = send!(Id, class(c"NSWindow"), c"alloc");
        let window = send!(Id, window, c"initWithContentRect:styleMask:backing:defer:", Frame = frame, usize = 0, usize = 2, bool = false);
        assert!(!window.is_null());
        send!((), window, c"setReleasedWhenClosed:", bool = false);
        send!((), window, c"orderFrontRegardless");
        let parent = send!(Id, window, c"contentView");
        let new = objc_allocateClassPair(class(c"NSObject"), c"DeskEvent".as_ptr(), 0);
        let methods: [(&CStr, *const c_void, &CStr); 8] = [
            (c"locationInWindow", location as *const c_void, c"{CGPoint=dd}@:"), (c"timestamp", timestamp as *const c_void, c"d@:"),
            (c"modifierFlags", flags as *const c_void, c"Q@:"), (c"scrollingDeltaY", scroll as *const c_void, c"d@:"),
            (c"scrollingDeltaX", timestamp as *const c_void, c"d@:"), (c"hasPreciseScrollingDeltas", precise as *const c_void, c"B@:"),
            (c"keyCode", code as *const c_void, c"S@:"), (c"characters", characters as *const c_void, c"@@:"),
        ];
        for (name, f, types) in methods { class_addMethod(new, sel_registerName(name.as_ptr()), f, types.as_ptr()); }
        objc_registerClassPair(new);
        Self { window, parent, child: Cell::new(null_mut()), event: send!(Id, new, c"new") }
    }
    pub fn handle(&self) -> clap_window_handle { clap_window_handle { cocoa: self.parent } }
    pub unsafe fn find_child(&self) {
        let views = send!(Id, self.parent, c"subviews");
        assert_eq!(send!(usize, views, c"count"), 1);
        self.child.set(send!(Id, views, c"objectAtIndex:", usize = 0));
    }
    pub unsafe fn pump(&self) {
        while CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.0, true) == 4 {}
    }
    pub unsafe fn mouse(&self, kind: Mouse, x: i32, y: i32, button: u32, time: u64) {
        let view = self.child.get();
        // From the plugin's coordinates to the window's, whose zero is at the bottom
        let at = send!(Point, view, c"convertPoint:toView:", Point = Point { x: x as f64, y: y as f64 }, Id = null_mut());
        let scroll = match button { 4 => 1.0, 5 => -1.0, _ => 0.0 };
        *EVENT.lock().unwrap() = Event { at, time: time as f64 / 1000.0, scroll, ..NOTHING };
        match (kind, button) {
            (Mouse::Move, _) => send!((), view, c"mouseMoved:", Id = self.event),
            (Mouse::Press, 4 | 5) => send!((), view, c"scrollWheel:", Id = self.event),
            (Mouse::Press, _) => send!((), view, c"mouseDown:", Id = self.event),
            (Mouse::Release, 4 | 5) => {}
            (Mouse::Release, _) => send!((), view, c"mouseUp:", Id = self.event),
        }
    }
    /// To whatever has the keyboard, as the system would.
    pub unsafe fn key(&self, key: Key) {
        let (code, c) = match key { Key::Char(c) => (0, c), Key::Erase => (51, '\u{7f}'), Key::Enter => (36, '\r'), Key::Escape => (53, '\u{1b}') };
        let mut text = [0; 8];
        c.encode_utf8(&mut text);
        *EVENT.lock().unwrap() = Event { code, text, ..NOTHING };
        let who = send!(Id, self.window, c"firstResponder");
        // Before the plugin takes the keyboard there is nobody to type to.
        let ours = send!(Id, send!(Id, who, c"className"), c"UTF8String") as *const c_char;
        if CStr::from_ptr(ours).to_bytes().starts_with(b"DopeText") { send!((), who, c"keyDown:", Id = self.event) }
    }
    pub unsafe fn shot(&self, path: &str) {
        self.pump();
        let image = send!(Id, send!(Id, self.child.get(), c"layer"), c"contents");
        assert!(!image.is_null(), "nothing has been drawn");
        let (w, h) = (CGImageGetWidth(image), CGImageGetHeight(image));
        let data = CGDataProviderCopyData(CGImageGetDataProvider(image));
        let pixels = std::slice::from_raw_parts(CFDataGetBytePtr(data), w * h * 4);
        let mut file = format!("P6 {w} {h} 255\n").into_bytes();
        file.extend(pixels.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]));
        CFRelease(data);
        std::fs::write(format!("{path}.ppm"), file).unwrap();
    }
    pub unsafe fn resize(&self, w: u32, h: u32) {
        send!((), self.window, c"setContentSize:", Point = Point { x: w as f64, y: h as f64 });
    }
    pub unsafe fn destroy(&self) {
        send!((), self.window, c"setContentView:", Id = null_mut());
        send!((), self.window, c"close");
    }
}
