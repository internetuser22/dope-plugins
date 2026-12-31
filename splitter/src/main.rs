//! The X11 side of Dope Split.

#![allow(non_upper_case_globals)] // Xlib event names in patterns

use dope::gui::{canvas::Canvas, put};
use dope_split_window::app::{App, Request, HEIGHT, WIDTH};
use dope_split_window::dnd::{Dnd, DndEvent};
use std::ffi::{c_uchar, CString};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::ptr::{null, null_mut};
use std::sync::mpsc::{channel, Sender};
use std::time::Duration;
use x11_dl::xlib::*;

/// Windows we drag over can vanish at any moment; that must not end the program.
unsafe extern "C" fn ignore_error(_: *mut Display, _: *mut XErrorEvent) -> i32 {
    0
}

/// Show a file dialog in the background. Without one installed, dropping files still works.
fn choose_file(send: Sender<Result<PathBuf, String>>) {
    std::thread::spawn(move || {
        let mut zenity = Command::new("zenity");
        zenity.args(["--file-selection", "--title=Choose a drum stem"]);
        zenity.arg("--file-filter=Audio | *.wav *.flac *.aif *.aiff *.mp3 *.ogg *.opus *.m4a *.WAV *.FLAC *.MP3");
        zenity.arg("--file-filter=All files | *");
        let mut kdialog = Command::new("kdialog");
        kdialog.args(["--title", "Choose a drum stem", "--getopenfilename", "."]);
        for mut command in [kdialog, zenity] {
            if let Ok(out) = command.stderr(Stdio::null()).output() {
                let path = String::from_utf8_lossy(&out.stdout).trim_end_matches('\n').to_string();
                if !path.is_empty() {
                    let _ = send.send(Ok(path.into()));
                }
                return;
            }
        }
        let _ = send.send(Err("No file dialog found; drop a file on the window instead".into()));
    });
}

fn main() {
    let mut app = App::default();
    if let Some(file) = std::env::args_os().nth(1) {
        app.open(file.into());
    }
    if let Err(e) = unsafe { run(app) } {
        eprintln!("dope-split-window: {e}");
        std::process::exit(1);
    }
}

unsafe fn run(mut app: App) -> Result<(), String> {
    let x = Xlib::open().map_err(|e| e.to_string())?;
    let d = (x.XOpenDisplay)(null());
    if d.is_null() {
        return Err("no X display (on Wayland, XWayland is needed)".into());
    }
    (x.XSetErrorHandler)(Some(ignore_error));
    let screen = (x.XDefaultScreen)(d);
    let root = (x.XRootWindow)(d, screen);
    let mut info: XVisualInfo = std::mem::zeroed();
    if (x.XMatchVisualInfo)(d, screen, 24, TrueColor, &mut info) == 0 {
        return Err("the display has no 24-bit colour".into());
    }
    let mut size = (WIDTH as u32, HEIGHT as u32);
    let mut attr: XSetWindowAttributes = std::mem::zeroed();
    attr.colormap = (x.XCreateColormap)(d, root, info.visual, AllocNone);
    attr.background_pixel = 0x121418;
    attr.event_mask = ExposureMask | ButtonPressMask | ButtonReleaseMask | PointerMotionMask | KeyPressMask | StructureNotifyMask;
    let window = (x.XCreateWindow)(
        d, root, 0, 0, size.0, size.1, 0, 24, InputOutput as u32, info.visual,
        CWBackPixel | CWBorderPixel | CWColormap | CWEventMask, &mut attr,
    );
    (x.XStoreName)(d, window, c"Dope Split".as_ptr());
    let mut class = XClassHint { res_name: c"dope-split".as_ptr() as *mut _, res_class: c"dope-split".as_ptr() as *mut _ };
    (x.XSetClassHint)(d, window, &mut class);
    let mut hints: XSizeHints = std::mem::zeroed();
    hints.flags = PMinSize;
    (hints.min_width, hints.min_height) = (WIDTH as i32 * 7 / 10, HEIGHT as i32 * 7 / 10);
    (x.XSetWMNormalHints)(d, window, &mut hints);
    let atom = |name: &str| (x.XInternAtom)(d, CString::new(name).unwrap_or_default().as_ptr(), 0);
    let mut close = atom("WM_DELETE_WINDOW");
    (x.XSetWMProtocols)(d, window, &mut close, 1);
    let pid = std::process::id() as u64;
    (x.XChangeProperty)(d, window, atom("_NET_WM_PID"), XA_CARDINAL, 32, PropModeReplace, &pid as *const _ as *const c_uchar, 1);
    let gc = (x.XCreateGC)(d, window, 0, null_mut());
    let grab_cursor = (x.XCreateFontCursor)(d, 58); // XC_hand1
    let mut dnd = Dnd::new(d, window).ok_or("cannot load Xlib")?;
    (x.XMapWindow)(d, window);

    let (send, chosen) = channel();
    let mut canvas: Option<Canvas> = None;
    loop {
        let mut exposed = false;
        while (x.XPending)(d) > 0 {
            let mut e: XEvent = std::mem::zeroed();
            (x.XNextEvent)(d, &mut e);
            let s = (size.0 as f64 / WIDTH).min(size.1 as f64 / HEIGHT);
            match dnd.handle(&e) {
                Some(DndEvent::Hover(on)) => {
                    app.drop_hover = on;
                    app.redraw();
                }
                Some(DndEvent::Dropped(files)) => {
                    if let Some(f) = files.into_iter().next() {
                        app.open(f);
                    }
                }
                None => {}
            }
            let mut request = None;
            match e.get_type() {
                Expose => exposed = true,
                ConfigureNotify => {
                    let new = (e.configure.width.max(1) as u32, e.configure.height.max(1) as u32);
                    if new != size {
                        size = new;
                        canvas = None;
                    }
                }
                ClientMessage if e.client_message.data.get_long(0) as Atom == close && e.client_message.format == 32 => {
                    return Ok(());
                }
                ButtonPress if e.button.button == 1 => request = app.press(e.button.x as f64 / s, e.button.y as f64 / s),
                MotionNotify if dnd.dragging() => dnd.motion(e.motion.x_root, e.motion.y_root, e.motion.time),
                MotionNotify => {
                    request = app.motion(e.motion.x as f64 / s, e.motion.y as f64 / s);
                    if let Some(Request::Drag(files)) = &request {
                        dnd.start(files, e.motion.time);
                        // Shows the hand over other windows; the button press already grabs the pointer.
                        let mask = (ButtonReleaseMask | PointerMotionMask) as u32;
                        (x.XChangeActivePointerGrab)(d, mask as i32 as u32, grab_cursor, e.motion.time);
                    }
                }
                ButtonRelease if e.button.button == 1 => {
                    dnd.release(e.button.time);
                    app.release();
                }
                KeyPress => match (x.XLookupKeysym)(&mut e.key, 0) {
                    0x20 => app.toggle_play(),
                    k @ 0x31..=0x37 => app.toggle_solo(k as usize - 0x31),
                    _ => {}
                },
                _ => {}
            }
            match request {
                Some(Request::ChooseFile) => choose_file(send.clone()),
                Some(Request::ShowFolder(p)) => {
                    std::thread::spawn(move || Command::new("xdg-open").arg(p).stdout(Stdio::null()).stderr(Stdio::null()).status());
                }
                Some(Request::Drag(_)) | None => {}
            }
        }
        while let Ok(c) = chosen.try_recv() {
            match c {
                Ok(file) => app.open(file),
                Err(e) => app.say(e),
            }
        }
        app.update();
        let fresh = canvas.is_none();
        if fresh {
            canvas = Canvas::new(size.0, size.1, (size.0 as f64 / WIDTH).min(size.1 as f64 / HEIGHT));
        }
        if let Some(c) = &canvas {
            if app.draw(c, fresh) || exposed {
                put(&x, d, window, gc, c, 0, size.1);
                (x.XFlush)(d);
            }
        }
        std::thread::sleep(Duration::from_millis(16));
    }
}
