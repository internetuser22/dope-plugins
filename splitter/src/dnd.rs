//! Drag and drop of files with other X11 programs (the XDND protocol), in both directions.

#![allow(non_upper_case_globals)] // Xlib event names in patterns

use std::ffi::{c_long, c_uchar, c_ulong, CString, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use x11_dl::xlib::*;

const VERSION: c_long = 5;

pub fn to_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            uri.push(b as char);
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

/// Local files in a `text/uri-list`.
pub fn from_uri_list(data: &[u8]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for line in data.split(|&b| b == b'\n' || b == b'\r' || b == 0) {
        let Some(rest) = line.strip_prefix(b"file://") else { continue };
        let Some(slash) = rest.iter().position(|&b| b == b'/') else { continue };
        let (mut out, mut i, rest) = (Vec::new(), 0, &rest[slash..]);
        while i < rest.len() {
            let hex = (rest[i] == b'%')
                .then(|| rest.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()))
                .flatten()
                .and_then(|h| u8::from_str_radix(h, 16).ok());
            out.push(hex.unwrap_or(rest[i]));
            i += if hex.is_some() { 3 } else { 1 };
        }
        files.push(PathBuf::from(OsStr::from_bytes(&out)));
    }
    files
}

struct Atoms {
    aware: Atom,
    enter: Atom,
    position: Atom,
    status: Atom,
    leave: Atom,
    drop: Atom,
    finished: Atom,
    selection: Atom,
    copy: Atom,
    uri_list: Atom,
    targets: Atom,
    inbox: Atom,
}

struct Outgoing {
    data: Vec<u8>,
    target: Window,
    accepted: bool,
    /// Released over the target; waiting for it to fetch the data.
    dropped: bool,
}

pub struct Dnd {
    x: Xlib,
    display: *mut Display,
    window: Window,
    atoms: Atoms,
    incoming: Window,
    outgoing: Option<Outgoing>,
}

pub enum DndEvent {
    /// A file is being held over the window (or no longer is).
    Hover(bool),
    Dropped(Vec<PathBuf>),
}

impl Dnd {
    /// # Safety
    /// The display must stay open, and the window alive, for as long as this exists.
    pub unsafe fn new(display: *mut Display, window: Window) -> Option<Self> {
        let x = Xlib::open().ok()?;
        let atom = |name: &str| {
            let name = CString::new(name).unwrap_or_default();
            (x.XInternAtom)(display, name.as_ptr(), 0)
        };
        let atoms = Atoms {
            aware: atom("XdndAware"),
            enter: atom("XdndEnter"),
            position: atom("XdndPosition"),
            status: atom("XdndStatus"),
            leave: atom("XdndLeave"),
            drop: atom("XdndDrop"),
            finished: atom("XdndFinished"),
            selection: atom("XdndSelection"),
            copy: atom("XdndActionCopy"),
            uri_list: atom("text/uri-list"),
            targets: atom("TARGETS"),
            inbox: atom("DOPE_SPLIT_DROP"),
        };
        let version = VERSION as c_ulong;
        (x.XChangeProperty)(display, window, atoms.aware, XA_ATOM, 32, PropModeReplace, &version as *const _ as *const c_uchar, 1);
        Some(Self { x, display, window, atoms, incoming: 0, outgoing: None })
    }

    fn send(&self, to: Window, kind: Atom, data: [c_long; 5]) {
        unsafe {
            let mut e: XEvent = std::mem::zeroed();
            e.client_message = XClientMessageEvent {
                type_: ClientMessage,
                serial: 0,
                send_event: 1,
                display: self.display,
                window: to,
                message_type: kind,
                format: 32,
                data: ClientMessageData::from(data),
            };
            (self.x.XSendEvent)(self.display, to, 0, 0, &mut e);
            (self.x.XFlush)(self.display);
        }
    }

    pub fn dragging(&self) -> bool {
        self.outgoing.as_ref().is_some_and(|o| !o.dropped)
    }

    /// Begin dragging files out; call from a button-press drag.
    pub fn start(&mut self, files: &[PathBuf], time: Time) {
        let data = files.iter().map(|f| to_uri(f) + "\r\n").collect::<String>().into_bytes();
        unsafe { (self.x.XSetSelectionOwner)(self.display, self.atoms.selection, self.window, time) };
        self.outgoing = Some(Outgoing { data, target: 0, accepted: false, dropped: false });
    }

    /// The innermost window under the pointer that understands drops.
    fn target_at(&self, rx: i32, ry: i32) -> Window {
        unsafe {
            let root = (self.x.XDefaultRootWindow)(self.display);
            let (mut at, mut found) = (root, 0);
            loop {
                let (mut cx, mut cy, mut child) = (0, 0, 0);
                if (self.x.XTranslateCoordinates)(self.display, root, at, rx, ry, &mut cx, &mut cy, &mut child) == 0
                    || child == 0
                {
                    return found;
                }
                at = child;
                if !self.property(at, self.atoms.aware, XA_ATOM).is_empty() {
                    found = at;
                }
            }
        }
    }

    /// Pointer moved to root coordinates during a drag.
    pub fn motion(&mut self, rx: i32, ry: i32, time: Time) {
        if !self.dragging() {
            return;
        }
        let mut target = self.target_at(rx, ry);
        if target == self.window {
            target = 0;
        }
        let Some(o) = &mut self.outgoing else { return };
        let old = std::mem::replace(&mut o.target, target);
        if old != target {
            o.accepted = false;
        }
        let me = self.window as c_long;
        if old != target {
            if old != 0 {
                self.send(old, self.atoms.leave, [me, 0, 0, 0, 0]);
            }
            if target != 0 {
                self.send(target, self.atoms.enter, [me, VERSION << 24, self.atoms.uri_list as c_long, 0, 0]);
            }
        }
        if target != 0 {
            let place = ((rx as c_long) << 16) | (ry as c_long & 0xffff);
            self.send(target, self.atoms.position, [me, 0, place, time as c_long, self.atoms.copy as c_long]);
        }
    }

    /// Button released during a drag.
    pub fn release(&mut self, time: Time) {
        let Some(o) = &mut self.outgoing else { return };
        if o.dropped {
            return;
        }
        let (target, accepted) = (o.target, o.accepted);
        o.dropped = accepted;
        let me = self.window as c_long;
        if accepted {
            self.send(target, self.atoms.drop, [me, 0, time as c_long, 0, 0]);
        } else {
            if target != 0 {
                self.send(target, self.atoms.leave, [me, 0, 0, 0, 0]);
            }
            self.outgoing = None;
        }
    }

    pub fn handle(&mut self, e: &XEvent) -> Option<DndEvent> {
        match e.get_type() {
            ClientMessage => self.message(unsafe { &e.client_message }),
            SelectionRequest => {
                self.serve(unsafe { &e.selection_request });
                None
            }
            SelectionNotify => {
                let s = unsafe { &e.selection };
                if s.selection != self.atoms.selection || self.incoming == 0 {
                    return None;
                }
                let data = if s.property == 0 { Vec::new() } else { self.property(self.window, self.atoms.inbox, 0) };
                unsafe { (self.x.XDeleteProperty)(self.display, self.window, self.atoms.inbox) };
                let files = from_uri_list(&data);
                let ok = !files.is_empty() as c_long;
                let source = std::mem::take(&mut self.incoming);
                let done = [self.window as c_long, ok, ok * self.atoms.copy as c_long, 0, 0];
                self.send(source, self.atoms.finished, done);
                Some(DndEvent::Dropped(files))
            }
            _ => None,
        }
    }

    fn message(&mut self, m: &XClientMessageEvent) -> Option<DndEvent> {
        let kind = m.message_type;
        let data = m.data.as_longs();
        let me = self.window as c_long;
        let source = data[0] as Window;
        if kind == self.atoms.enter {
            self.incoming = source;
        } else if kind == self.atoms.position && source == self.incoming {
            // Files are checked when they arrive; the source only needs to know we take drops.
            self.send(source, self.atoms.status, [me, 1, 0, 0, self.atoms.copy as c_long]);
            return Some(DndEvent::Hover(true));
        } else if kind == self.atoms.leave && source == self.incoming {
            self.incoming = 0;
            return Some(DndEvent::Hover(false));
        } else if kind == self.atoms.drop && source == self.incoming {
            unsafe {
                let a = &self.atoms;
                (self.x.XConvertSelection)(self.display, a.selection, a.uri_list, a.inbox, self.window, data[2] as Time);
            }
            return Some(DndEvent::Hover(false));
        } else if let Some(o) = &mut self.outgoing {
            if kind == self.atoms.status && source == o.target {
                o.accepted = data[1] & 1 == 1;
            } else if kind == self.atoms.finished {
                self.outgoing = None;
            }
        }
        None
    }

    /// Another program asks for the dragged files.
    fn serve(&self, r: &XSelectionRequestEvent) {
        unsafe {
            let a = &self.atoms;
            let mut property = if r.property == 0 { r.target } else { r.property };
            let put = |kind: Atom, format: i32, data: *const c_uchar, n: usize| {
                (self.x.XChangeProperty)(self.display, r.requestor, property, kind, format, PropModeReplace, data, n as i32);
            };
            match &self.outgoing {
                Some(o) if r.selection == a.selection && r.target == a.uri_list => {
                    put(a.uri_list, 8, o.data.as_ptr(), o.data.len())
                }
                Some(_) if r.selection == a.selection && r.target == a.targets => {
                    let list = [a.targets, a.uri_list];
                    put(XA_ATOM, 32, list.as_ptr() as *const c_uchar, list.len())
                }
                _ => property = 0,
            }
            let mut e: XEvent = std::mem::zeroed();
            e.selection = XSelectionEvent {
                type_: SelectionNotify,
                serial: 0,
                send_event: 1,
                display: self.display,
                requestor: r.requestor,
                selection: r.selection,
                target: r.target,
                property,
                time: r.time,
            };
            (self.x.XSendEvent)(self.display, r.requestor, 0, 0, &mut e);
            (self.x.XFlush)(self.display);
        }
    }

    /// A property's bytes (8-bit formats) or a non-empty marker (others). `kind` 0 means any type.
    fn property(&self, window: Window, name: Atom, kind: Atom) -> Vec<u8> {
        unsafe {
            let (mut actual, mut format, mut n, mut left, mut data) = (0, 0, 0, 0, null_mut());
            let status = (self.x.XGetWindowProperty)(
                self.display, window, name, 0, 1 << 20, 0, kind, &mut actual, &mut format, &mut n, &mut left, &mut data,
            );
            if status != 0 || data.is_null() {
                return Vec::new();
            }
            let bytes = std::slice::from_raw_parts(data, n as usize).to_vec();
            (self.x.XFree)(data as *mut _);
            bytes
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_round_trip() {
        let files = [PathBuf::from("/tmp/My Drums #1 (50%) – ü.wav"), PathBuf::from("/a/b.wav")];
        let list = files.iter().map(|f| to_uri(f) + "\r\n").collect::<String>();
        assert_eq!(from_uri_list(list.as_bytes()), files);
        assert_eq!(from_uri_list(b"# note\r\nfile://host/x%20y\r\nhttp://no\r\nfile:///bad%zz"), [Path::new("/x y"), Path::new("/bad%zz")]);
    }
}
