//! The window under macOS: a view with a layer that shows the canvas. Events wait in a queue until the
//! window's own timer comes round, so nothing here is ever called back while it is at work.
//!
//! Hosts measure in points. The canvas has as many pixels to a point as the screen it is on.

use super::bar::Key;
use super::{Canvas, Event, Face, Kind, Panel, Shared, NOTCH};
use std::cell::{Cell, RefCell};
use std::ffi::{c_char, c_void, CStr};
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::Arc;

type Id = *mut c_void;
type Sel = *const c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct Point {
    x: f64,
    y: f64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Size {
    w: f64,
    h: f64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct Frame {
    at: Point,
    size: Size,
}

#[link(name = "objc")]
extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn objc_allocateClassPair(parent: Id, name: *const c_char, extra: usize) -> Id;
    fn objc_registerClassPair(class: Id);
    fn class_addMethod(class: Id, name: Sel, f: *const c_void, types: *const c_char) -> bool;
    fn class_addIvar(class: Id, name: *const c_char, size: usize, align: u8, types: *const c_char) -> bool;
    fn object_getInstanceVariable(o: Id, name: *const c_char, out: *mut *mut c_void) -> *const c_void;
    fn object_setInstanceVariable(o: Id, name: *const c_char, value: *mut c_void) -> *const c_void;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}
#[link(name = "AppKit", kind = "framework")]
extern "C" {}
#[link(name = "QuartzCore", kind = "framework")]
extern "C" {}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFRunLoopCommonModes: *const c_void;
    fn CFRunLoopGetMain() -> *mut c_void;
    fn CFRunLoopAddTimer(run_loop: *mut c_void, timer: *mut c_void, mode: *const c_void);
    fn CFRunLoopTimerCreate(
        allocator: *const c_void, first: f64, interval: f64, flags: usize, order: isize,
        f: extern "C" fn(*mut c_void, *mut c_void), context: *mut TimerContext,
    ) -> *mut c_void;
    fn CFRunLoopTimerInvalidate(timer: *mut c_void);
    fn CFAbsoluteTimeGetCurrent() -> f64;
    fn CFDataCreate(allocator: *const c_void, bytes: *const u8, length: isize) -> *mut c_void;
    fn CFRelease(o: *mut c_void);
}
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    static kCGColorSpaceSRGB: *const c_void;
    fn CGColorSpaceCreateWithName(name: *const c_void) -> *mut c_void;
    fn CGDataProviderCreateWithCFData(data: *mut c_void) -> *mut c_void;
    fn CGImageCreate(
        w: usize, h: usize, component_bits: usize, pixel_bits: usize, row_bytes: usize, space: *mut c_void, info: u32,
        provider: *mut c_void, decode: *const f64, smooth: bool, intent: i32,
    ) -> *mut c_void;
}

#[repr(C)]
struct TimerContext {
    version: isize,
    info: *mut c_void,
    retain: *const c_void,
    release: *const c_void,
    describe: *const c_void,
}

/// Send a message: what comes back, to whom, which, and then the type and value of each argument.
macro_rules! send {
    ($back:ty, $to:expr, $name:literal $(, $type:ty = $value:expr)*) => {{
        let f: unsafe extern "C" fn(Id, Sel $(, $type)*) -> $back = std::mem::transmute(objc_msgSend as *const c_void);
        f($to, sel_registerName($name.as_ptr()) $(, $value)*)
    }};
}

/// kCGImageAlphaNoneSkipFirst and kCGBitmapByteOrder32Little: blue comes first in memory
const BGRX: u32 = 6 | 2 << 12;
const SHIFT: usize = 1 << 17;
const CONTROL: usize = 1 << 18;
const COMMAND: usize = 1 << 20;
/// Entered and exited, moved, always, and wherever the view can be seen
const TRACKING: usize = 0x01 | 0x02 | 0x80 | 0x200;
const POST: &CStr = c"post";

/// What the views' methods work with.
#[derive(Default)]
struct Post {
    events: RefCell<Vec<Event>>,
    busy: Cell<bool>,
    tick: RefCell<Option<Rc<dyn Fn()>>>,
}

pub struct Gui {
    post: Rc<Post>,
    face: Face,
    /// In points
    size: (u32, u32),
    /// Pixels to a point
    ratio: f64,
    view: Id,
    layer: Id,
    timer: *mut c_void,
    /// The text view that holds the keyboard for us, and who had it before.
    keyboard: Option<(Id, Id)>,
    visible: bool,
}

unsafe fn class(name: &CStr) -> Id {
    objc_getClass(name.as_ptr())
}

/// Our own kind of `parent`. Classes are shared by the whole program, so the name has to differ for
/// every copy and version of the plugin.
unsafe fn make(what: &str, parent: &CStr, methods: &[(&CStr, *const c_void, &CStr)]) -> Id {
    let name = format!("{what}_{}_{:x}\0", env!("CARGO_PKG_VERSION").replace('.', "_"), on_timer as *const () as usize);
    let made = objc_getClass(name.as_ptr() as *const c_char);
    if !made.is_null() {
        return made;
    }
    let new = objc_allocateClassPair(class(parent), name.as_ptr() as *const c_char, 0);
    if new.is_null() {
        return new;
    }
    class_addIvar(new, POST.as_ptr(), size_of::<Id>(), align_of::<Id>().trailing_zeros() as u8, c"^v".as_ptr());
    for (name, f, types) in methods {
        class_addMethod(new, sel_registerName(name.as_ptr()), *f, types.as_ptr());
    }
    objc_registerClassPair(new);
    new
}

unsafe fn view_class() -> Id {
    let event = c"v@:@";
    make("DopeView", c"NSView", &[
        (c"isFlipped", yes as *const c_void, c"B@:"),
        (c"isOpaque", yes as *const c_void, c"B@:"),
        (c"mouseDownCanMoveWindow", no as *const c_void, c"B@:"),
        (c"acceptsFirstMouse:", yes_to as *const c_void, c"B@:@"),
        (c"mouseDown:", mouse_down as *const c_void, event),
        (c"mouseUp:", mouse_up as *const c_void, event),
        (c"mouseDragged:", mouse_moved as *const c_void, event),
        (c"mouseMoved:", mouse_moved as *const c_void, event),
        (c"mouseEntered:", mouse_moved as *const c_void, event),
        (c"mouseExited:", mouse_exited as *const c_void, event),
        (c"scrollWheel:", scroll_wheel as *const c_void, event),
    ])
}
/// Hosts keep their shortcuts, such as space, from nothing but a real text view.
unsafe fn text_class() -> Id {
    make("DopeText", c"NSTextView", &[(c"keyDown:", key_down as *const c_void, c"v@:@")])
}

extern "C" fn yes(_: Id, _: Sel) -> bool {
    true
}
extern "C" fn no(_: Id, _: Sel) -> bool {
    false
}
extern "C" fn yes_to(_: Id, _: Sel, _: Id) -> bool {
    true
}

unsafe fn push(view: Id, e: Event) {
    let mut post = null_mut();
    object_getInstanceVariable(view, POST.as_ptr(), &mut post);
    if let Some(post) = (post as *const Post).as_ref() {
        post.events.borrow_mut().push(e);
    }
}
/// Where in the view, in points from the top left.
unsafe fn place(view: Id, event: Id) -> (f64, f64) {
    let at = send!(Point, event, c"locationInWindow");
    let at = send!(Point, view, c"convertPoint:fromView:", Point = at, Id = null_mut());
    (at.x, at.y)
}
unsafe fn flags(event: Id) -> usize {
    send!(usize, event, c"modifierFlags")
}
unsafe extern "C" fn mouse_down(view: Id, _: Sel, event: Id) {
    let (x, y) = place(view, event);
    let time = send!(f64, event, c"timestamp") * 1000.0;
    push(view, Event::Press(x, y, time as u64 as u32));
}
unsafe extern "C" fn mouse_up(view: Id, _: Sel, _: Id) {
    push(view, Event::Release);
}
unsafe extern "C" fn mouse_moved(view: Id, _: Sel, event: Id) {
    let (x, y) = place(view, event);
    push(view, Event::Move(x, y, flags(event) & SHIFT != 0));
}
unsafe extern "C" fn mouse_exited(view: Id, _: Sel, _: Id) {
    push(view, Event::Leave);
}
unsafe extern "C" fn scroll_wheel(view: Id, _: Sel, event: Id) {
    let (x, y) = place(view, event);
    let fine = flags(event) & SHIFT != 0;
    let mut by = send!(f64, event, c"scrollingDeltaY");
    if by == 0.0 && fine {
        by = send!(f64, event, c"scrollingDeltaX"); // where the system puts it while shift is held
    }
    // Trackpads count in points. Wheels count in lines, but a slow notch is only a tenth of one.
    let steps = match send!(bool, event, c"hasPreciseScrollingDeltas") {
        true => by / 10.0,
        false if by == 0.0 => 0.0,
        false => by.signum() * by.abs().max(1.0),
    };
    let units = steps * NOTCH as f64;
    push(view, Event::Wheel(x, y, units.clamp(-1e6, 1e6) as i32, fine));
}
unsafe extern "C" fn key_down(view: Id, _: Sel, event: Id) {
    match send!(u16, event, c"keyCode") {
        36 | 76 => return push(view, Event::Key(Key::Enter)),
        53 => return push(view, Event::Key(Key::Escape)),
        51 | 117 => return push(view, Event::Key(Key::Erase)),
        _ => {}
    }
    if flags(event) & (COMMAND | CONTROL) != 0 {
        return;
    }
    let text = send!(Id, event, c"characters");
    let text = if text.is_null() { null() } else { send!(*const c_char, text, c"UTF8String") };
    if text.is_null() {
        return;
    }
    // Arrows and the like come as characters from a private range.
    let typed = |c: &char| !c.is_control() && !('\u{f700}'..='\u{f8ff}').contains(c);
    for c in CStr::from_ptr(text).to_string_lossy().chars().filter(typed) {
        push(view, Event::Key(Key::Text(c)));
    }
}

extern "C" fn on_timer(_: *mut c_void, info: *mut c_void) {
    // Our own share: the window may be gone by the time the plugin is done with a tick.
    let post = unsafe {
        Rc::increment_strong_count(info as *const Post);
        Rc::from_raw(info as *const Post)
    };
    // A host may run its event loop while we talk to it.
    if !post.busy.replace(true) {
        let tick = post.tick.borrow().clone();
        if let Some(tick) = tick {
            // Or what the system hands out along the way would pile up until the next real event.
            let pool = unsafe { objc_autoreleasePoolPush() };
            tick();
            unsafe { objc_autoreleasePoolPop(pool) };
        }
        post.busy.set(false);
    }
}

impl Gui {
    pub fn new(kind: Kind, shared: Arc<Shared>, notify: Box<dyn Fn()>) -> Option<Self> {
        let face = Face::new(kind, shared, notify);
        Some(Self {
            post: Default::default(),
            size: face.size,
            face,
            ratio: 1.0,
            view: null_mut(),
            layer: null_mut(),
            timer: null_mut(),
            keyboard: None,
            visible: false,
        })
    }
    /// What to call regularly while there is a window; it should come back to `tick`.
    pub fn on_timer(&mut self, f: Box<dyn Fn()>) {
        *self.post.tick.borrow_mut() = Some(f.into());
    }
    pub fn size(&self) -> (u32, u32) {
        self.size
    }
    pub fn set_scale(&mut self, scale: f64) {
        let (w, h) = self.face.scaled(scale);
        self.set_size(w, h);
    }
    pub fn set_size(&mut self, w: u32, h: u32) -> bool {
        let pixels = |v: u32| (v as f64 * self.ratio).round() as u32;
        if !self.face.resize(pixels(w), pixels(h)) {
            return false;
        }
        self.size = (w, h);
        if !self.view.is_null() {
            unsafe { send!((), self.view, c"setFrameSize:", Size = Size { w: w as f64, h: h as f64 }) };
        }
        true
    }

    pub fn attach(&mut self, parent: Id) -> bool {
        if !self.view.is_null() || parent.is_null() {
            return false;
        }
        unsafe {
            let class_ = view_class();
            if class_.is_null() {
                return false;
            }
            let frame = Frame { at: Point { x: 0.0, y: 0.0 }, size: Size { w: self.size.0 as f64, h: self.size.1 as f64 } };
            self.view = send!(Id, send!(Id, class_, c"alloc"), c"initWithFrame:", Frame = frame);
            if self.view.is_null() {
                return false;
            }
            object_setInstanceVariable(self.view, POST.as_ptr(), Rc::as_ptr(&self.post) as *mut c_void);
            // A layer given before the view asks for one stays ours to fill.
            self.layer = send!(Id, class(c"CALayer"), c"layer");
            send!((), self.view, c"setLayer:", Id = self.layer);
            send!((), self.view, c"setWantsLayer:", bool = true);
            let area = send!(Id, class(c"NSTrackingArea"), c"alloc");
            let area = send!(Id, area, c"initWithRect:options:owner:userInfo:", Frame = frame, usize = TRACKING, Id = self.view, Id = null_mut());
            send!((), self.view, c"addTrackingArea:", Id = area);
            send!((), area, c"release");
            send!((), parent, c"addSubview:", Id = self.view);

            let mut context = TimerContext {
                version: 0,
                info: Rc::as_ptr(&self.post) as *mut c_void,
                retain: null(),
                release: null(),
                describe: null(),
            };
            let interval = 1.0 / 60.0;
            self.timer = CFRunLoopTimerCreate(null(), CFAbsoluteTimeGetCurrent() + interval, interval, 0, 0, on_timer, &mut context);
            // Also while menus are open and windows are being resized
            CFRunLoopAddTimer(CFRunLoopGetMain(), self.timer, kCFRunLoopCommonModes);
        }
        self.visible = true;
        true
    }
    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        if !self.view.is_null() {
            unsafe { send!((), self.view, c"setHidden:", bool = !visible) };
        }
    }

    pub fn tick(&mut self) {
        if self.view.is_null() {
            return;
        }
        let events = self.post.events.take();
        let window = unsafe { send!(Id, self.view, c"window") };
        if window.is_null() {
            return;
        }
        // The window may have been moved to another screen.
        let ratio = unsafe { send!(f64, window, c"backingScaleFactor") }.clamp(1.0, 4.0);
        if ratio != self.ratio {
            self.ratio = ratio;
            self.set_size(self.size.0, self.size.1);
        }
        self.face.handle(events, ratio);
        self.hold_keyboard(window, self.face.bar.typing() && self.visible);
        if self.visible && self.face.draw(false).is_some() {
            if let Some(canvas) = &self.face.canvas {
                unsafe { show(self.layer, canvas) }
            }
        }
    }

    /// Take the keyboard while something is typed, and give it back afterwards.
    fn hold_keyboard(&mut self, window: Id, wanted: bool) {
        unsafe {
            if wanted && self.keyboard.is_none() {
                let before = send!(Id, window, c"firstResponder");
                let frame = Frame { at: Point { x: -9.0, y: -9.0 }, size: Size { w: 1.0, h: 1.0 } };
                let text = send!(Id, send!(Id, text_class(), c"alloc"), c"initWithFrame:", Frame = frame);
                if text.is_null() {
                    return;
                }
                object_setInstanceVariable(text, POST.as_ptr(), Rc::as_ptr(&self.post) as *mut c_void);
                send!((), text, c"setDrawsBackground:", bool = false);
                send!((), self.view, c"addSubview:", Id = text);
                if !before.is_null() {
                    send!(Id, before, c"retain");
                }
                send!(bool, window, c"makeFirstResponder:", Id = text);
                self.keyboard = Some((text, before));
            } else if !wanted {
                if let Some((text, before)) = self.keyboard.take() {
                    // Unless the user has moved on to something else already
                    if !window.is_null() && send!(Id, window, c"firstResponder") == text {
                        send!(bool, window, c"makeFirstResponder:", Id = before);
                    }
                    object_setInstanceVariable(text, POST.as_ptr(), null_mut());
                    send!((), text, c"removeFromSuperview");
                    send!((), text, c"release");
                    if !before.is_null() {
                        send!((), before, c"release");
                    }
                }
            }
        }
    }
}

/// Make the canvas, as it is now, what the layer shows.
unsafe fn show(layer: Id, canvas: &Canvas) {
    let (w, h) = (canvas.size.0 as usize, canvas.size.1 as usize);
    let data = canvas.with_pixels(|p| CFDataCreate(null(), p.as_ptr() as *const u8, size_of_val(p) as isize));
    if data.is_null() {
        return;
    }
    let provider = CGDataProviderCreateWithCFData(data);
    let space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    let image = CGImageCreate(w, h, 8, 32, w * 4, space, BGRX, provider, null(), false, 0);
    // At once, rather than fading over
    let transaction = class(c"CATransaction");
    send!((), transaction, c"begin");
    send!((), transaction, c"setDisableActions:", bool = true);
    send!((), layer, c"setContents:", Id = image);
    send!((), transaction, c"commit");
    for o in [image, space, provider, data] {
        if !o.is_null() {
            CFRelease(o);
        }
    }
}

impl Drop for Gui {
    fn drop(&mut self) {
        self.face.bar.release();
        self.post.tick.take();
        if self.view.is_null() {
            return;
        }
        unsafe {
            CFRunLoopTimerInvalidate(self.timer);
            CFRelease(self.timer);
            let window = send!(Id, self.view, c"window");
            self.hold_keyboard(window, false);
            // Someone else may hold on to the view for a little longer.
            object_setInstanceVariable(self.view, POST.as_ptr(), null_mut());
            send!((), self.view, c"removeFromSuperview");
            send!((), self.view, c"release");
        }
    }
}
