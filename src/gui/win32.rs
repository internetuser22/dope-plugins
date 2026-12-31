//! The window under Windows. Messages wait in a queue until the window's own timer comes round, so
//! nothing here is ever called back while it is at work.

use super::bar::Key;
use super::{Canvas, Face, Kind, Panel, Shared};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::rc::Rc;
use std::sync::Arc;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::*;
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const TIMER: usize = 1;
/// Shift is held, in a mouse message
const MK_SHIFT: u32 = 4;

enum Event {
    Press(i32, i32, u32),
    Move(i32, i32, bool),
    /// In units of 1/120 of a notch
    Wheel(i32, i32, i32, bool),
    Release,
    Leave,
    Key(Key),
}

/// What the window procedure works with. The window owns one share, `Gui` the other.
#[derive(Default)]
struct Post {
    events: RefCell<Vec<Event>>,
    exposed: Cell<bool>,
    /// Whether the window still exists
    alive: Cell<bool>,
    /// Asked for a message when the mouse leaves
    watching: Cell<bool>,
    typing: Cell<bool>,
    busy: Cell<bool>,
    tick: RefCell<Option<Rc<dyn Fn()>>>,
}

pub struct Gui {
    window: HWND,
    post: Rc<Post>,
    face: Face,
    /// The text box that holds the keyboard for us, and who had it before.
    keyboard: Option<(HWND, HWND)>,
    visible: bool,
    /// What is left of the wheel's turns after whole notches
    turned: i32,
}

/// This module, not the host's program.
fn instance() -> HINSTANCE {
    let mut module = null_mut();
    let here = procedure as *const () as *const u16;
    let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    unsafe { GetModuleHandleExW(flags, here, &mut module) };
    module
}

/// Different for every copy of the plugin that is loaded, since each has its own procedure.
fn class_name() -> Vec<u16> {
    format!("Dope {:x}\0", procedure as *const () as usize).encode_utf16().collect()
}

impl Gui {
    pub fn new(kind: Kind, shared: Arc<Shared>, notify: Box<dyn Fn()>) -> Option<Self> {
        let face = Face::new(kind, shared, notify);
        Some(Self { window: null_mut(), post: Default::default(), face, keyboard: None, visible: false, turned: 0 })
    }
    /// What to call regularly while there is a window; it should come back to `tick`.
    pub fn on_timer(&mut self, f: Box<dyn Fn()>) {
        *self.post.tick.borrow_mut() = Some(f.into());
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
        if fits && self.post.alive.get() {
            let flags = SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE;
            unsafe { SetWindowPos(self.window, null_mut(), 0, 0, w as i32, h as i32, flags) };
        }
        fits
    }

    pub fn attach(&mut self, parent: *mut c_void) -> bool {
        if self.post.alive.get() {
            return false;
        }
        unsafe {
            let name = class_name();
            let class = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(procedure),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: instance(),
                hIcon: null_mut(),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: name.as_ptr(),
            };
            RegisterClassW(&class); // fails harmlessly if another window did it already
            let (w, h) = self.face.size;
            let style = WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS;
            let share = Rc::into_raw(self.post.clone());
            self.window =
                CreateWindowExW(0, name.as_ptr(), null(), style, 0, 0, w as i32, h as i32, parent, null_mut(), instance(), share as *const _);
            if self.window.is_null() {
                // Without WM_NCCREATE the window never took its share.
                if !self.post.alive.get() && Rc::strong_count(&self.post) > 1 {
                    drop(Rc::from_raw(share));
                }
                return false;
            }
            SetTimer(self.window, TIMER, 16, None);
        }
        self.visible = true;
        true
    }
    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        if self.post.alive.get() {
            unsafe { ShowWindow(self.window, if visible { SW_SHOWNA } else { SW_HIDE }) };
        }
    }

    pub fn tick(&mut self) {
        if !self.post.alive.get() {
            return;
        }
        let events = self.post.events.take();
        for e in events {
            match e {
                Event::Press(x, y, time) => self.face.press(x, y, time),
                Event::Move(x, y, fine) => self.face.motion(x, y, fine),
                Event::Wheel(x, y, by, fine) => {
                    self.turned += by;
                    let notches = self.turned / WHEEL_DELTA as i32;
                    self.turned -= notches * WHEEL_DELTA as i32;
                    for _ in 0..notches.abs().min(20) {
                        self.face.wheel(x, y, notches.signum() as f64, fine);
                    }
                }
                Event::Release => self.face.bar.release(),
                Event::Leave => self.face.bar.leave(),
                Event::Key(key) if self.face.bar.typing() => self.face.bar.key(key),
                Event::Key(_) => {}
            }
        }
        self.hold_keyboard(self.face.bar.typing() && self.visible);
        if !self.visible {
            return;
        }
        if let Some((y0, y1)) = self.face.draw(self.post.exposed.take()) {
            if let Some(canvas) = &self.face.canvas {
                unsafe {
                    let dc = GetDC(self.window);
                    put(dc, canvas, y0, y1);
                    ReleaseDC(self.window, dc);
                }
            }
        }
    }

    /// Take the keyboard while a name is typed, and give it back afterwards.
    fn hold_keyboard(&mut self, wanted: bool) {
        self.post.typing.set(wanted);
        unsafe {
            if wanted && self.keyboard.is_none() {
                // Hosts keep their shortcuts, such as space, from nothing but a real text box.
                let class: Vec<u16> = "EDIT\0".encode_utf16().collect();
                let style = WS_CHILD | WS_VISIBLE;
                let edit =
                    CreateWindowExW(0, class.as_ptr(), null(), style, -9, -9, 1, 1, self.window, null_mut(), instance(), null());
                if edit.is_null() {
                    return;
                }
                let usual = SetWindowLongPtrW(edit, GWLP_WNDPROC, typist as *const () as isize);
                SetWindowLongPtrW(edit, GWLP_USERDATA, usual);
                self.keyboard = Some((edit, SetFocus(edit)));
            } else if !wanted {
                if let Some((edit, before)) = self.keyboard.take() {
                    // Unless the user has moved on to another window already
                    if GetFocus() == edit {
                        SetFocus(before);
                    }
                    DestroyWindow(edit);
                }
            }
        }
    }
}

/// The text box only lends its name: what is typed goes to the window it belongs to.
unsafe extern "system" fn typist(edit: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match message {
        WM_GETDLGCODE => (DLGC_WANTALLKEYS | DLGC_WANTCHARS | DLGC_HASSETSEL) as LRESULT,
        WM_CHAR | WM_KEYDOWN => SendMessageW(GetParent(edit), message, w, l),
        _ => {
            let usual: WNDPROC = std::mem::transmute(GetWindowLongPtrW(edit, GWLP_USERDATA));
            CallWindowProcW(usual, edit, message, w, l)
        }
    }
}

/// Copy rows `y0..y1` of the canvas to a window.
unsafe fn put(dc: HDC, canvas: &Canvas, y0: u32, y1: u32) {
    if y1 <= y0 || dc.is_null() {
        return;
    }
    let (w, rows) = (canvas.size.0 as i32, (y1 - y0) as i32);
    let mut info: BITMAPINFO = std::mem::zeroed();
    info.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -rows, // from the top down
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..std::mem::zeroed()
    };
    canvas.with_pixels(|pixels| {
        let from = pixels[y0 as usize * w as usize..].as_ptr() as *const c_void;
        SetDIBitsToDevice(dc, 0, y0 as i32, w as u32, rows as u32, 0, 0, 0, rows as u32, from, &info, DIB_RGB_COLORS);
    });
}

unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == WM_NCCREATE {
        let post = (*(l as *const CREATESTRUCTW)).lpCreateParams as *const Post;
        (*post).alive.set(true);
        SetWindowLongPtrW(window, GWLP_USERDATA, post as isize);
        return DefWindowProcW(window, message, w, l);
    }
    let share = GetWindowLongPtrW(window, GWLP_USERDATA) as *const Post;
    if share.is_null() {
        return DefWindowProcW(window, message, w, l);
    }
    if message == WM_NCDESTROY {
        SetWindowLongPtrW(window, GWLP_USERDATA, 0);
        (*share).alive.set(false);
        drop(Rc::from_raw(share));
        return DefWindowProcW(window, message, w, l);
    }
    // Our own share: the window may be gone by the time the plugin is done with a tick.
    Rc::increment_strong_count(share);
    let post = Rc::from_raw(share);
    let push = |e| post.events.borrow_mut().push(e);
    let (x, y) = (l as i16 as i32, (l >> 16) as i16 as i32);
    let fine = w as u32 & MK_SHIFT != 0;
    match message {
        WM_TIMER if w == TIMER => {
            // A host may run its message loop while we talk to it.
            if !post.busy.replace(true) {
                let tick = post.tick.borrow().clone();
                if let Some(tick) = tick {
                    tick();
                }
                post.busy.set(false);
            }
        }
        WM_PAINT => {
            ValidateRect(window, null());
            post.exposed.set(true);
        }
        WM_ERASEBKGND => return 1,
        WM_LBUTTONDOWN => {
            push(Event::Press(x, y, GetMessageTime() as u32));
            SetCapture(window);
        }
        WM_LBUTTONUP => {
            push(Event::Release);
            ReleaseCapture();
        }
        // Someone else took the mouse during a drag.
        WM_CAPTURECHANGED => push(Event::Release),
        WM_MOUSEMOVE => {
            if !post.watching.replace(true) {
                let mut ask = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: window,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut ask);
            }
            // Only the latest position counts.
            let mut events = post.events.borrow_mut();
            if let Some(Event::Move(..)) = events.last() {
                events.pop();
            }
            events.push(Event::Move(x, y, fine));
        }
        WM_MOUSELEAVE => {
            post.watching.set(false);
            push(Event::Leave);
        }
        WM_MOUSEWHEEL => {
            let mut at = POINT { x, y }; // on the screen, unlike the others
            ScreenToClient(window, &mut at);
            push(Event::Wheel(at.x, at.y, (w >> 16) as i16 as i32, fine));
        }
        WM_KEYDOWN if post.typing.get() && w as u16 == VK_DELETE => push(Event::Key(Key::Erase)),
        WM_CHAR if post.typing.get() => match char::from_u32(w as u32) {
            Some('\r') => push(Event::Key(Key::Enter)),
            Some('\u{1b}') => push(Event::Key(Key::Escape)),
            Some('\u{8}') => push(Event::Key(Key::Erase)),
            Some(c) if !c.is_control() => push(Event::Key(Key::Text(c))),
            _ => {}
        },
        _ => return DefWindowProcW(window, message, w, l),
    }
    0
}

impl Drop for Gui {
    fn drop(&mut self) {
        self.face.bar.release();
        self.post.tick.take();
        unsafe {
            if self.post.alive.get() {
                self.hold_keyboard(false);
                DestroyWindow(self.window);
            }
            // Refused as long as other windows use it. It must not outlive the plugin's code.
            UnregisterClassW(class_name().as_ptr(), instance());
        }
    }
}
