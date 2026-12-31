//! The host's window under Windows, and synthetic input for the plugin's.
use crate::{Key, Mouse};
use clap_sys::ext::gui::*;
use std::cell::Cell;
use std::ffi::CStr;
use std::ptr::{null, null_mut};
use windows_sys::Win32::{Foundation::*, Graphics::Gdi::*, UI::WindowsAndMessaging::*};

pub const API: &CStr = CLAP_WINDOW_API_WIN32;

pub struct Desk { parent: HWND, child: Cell<HWND>, clicked: Cell<(i32, i32, u64)> }

impl Desk {
    pub unsafe fn new(w: u32, h: u32) -> Self {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let parent = CreateWindowExW(0, class.as_ptr(), null(), WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN, 0, 0, w as i32, h as i32, null_mut(), null_mut(), null_mut(), null());
        assert!(!parent.is_null());
        Self { parent, child: Cell::new(null_mut()), clicked: Cell::new((0, 0, 0)) }
    }
    pub fn handle(&self) -> clap_window_handle { clap_window_handle { win32: self.parent } }
    pub unsafe fn find_child(&self) {
        let child = GetWindow(self.parent, GW_CHILD);
        assert!(!child.is_null() && GetWindow(child, GW_HWNDNEXT).is_null());
        self.child.set(child);
    }
    pub unsafe fn pump(&self) {
        let mut m: MSG = std::mem::zeroed();
        while PeekMessageW(&mut m, null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
    pub unsafe fn mouse(&self, kind: Mouse, x: i32, y: i32, button: u32, time: u64) {
        let at = |x: i32, y: i32| (y << 16 | x & 0xffff) as isize;
        let post = |m, w, l| assert!(PostMessageW(self.child.get(), m, w, l) != 0);
        match (kind, button) {
            (Mouse::Move, _) => post(WM_MOUSEMOVE, 0, at(x, y)),
            (Mouse::Press, 4 | 5) => {
                let mut p = POINT { x, y };
                ClientToScreen(self.child.get(), &mut p);
                post(WM_MOUSEWHEEL, ((if button == 4 { 120i32 } else { -120 }) << 16) as usize, at(p.x, p.y));
            }
            (Mouse::Press, _) => {
                // Messages carry the real time, so what is not meant as a double click has to wait.
                let (px, py, t) = self.clicked.replace((x, y, time));
                if time - t >= 1000 && (x - px).abs() + (y - py).abs() < 10 { std::thread::sleep(std::time::Duration::from_millis(400)) }
                post(WM_LBUTTONDOWN, 1, at(x, y));
            }
            (Mouse::Release, 4 | 5) => {}
            (Mouse::Release, _) => post(WM_LBUTTONUP, 0, at(x, y)),
        }
    }
    pub unsafe fn key(&self, key: Key) {
        let c = match key { Key::Char(c) => c, Key::Erase => '\u{8}', Key::Enter => '\r', Key::Escape => '\u{1b}' };
        PostMessageW(self.child.get(), WM_CHAR, c as usize, 0);
    }
    pub unsafe fn shot(&self, path: &str) {
        self.pump();
        let mut r: RECT = std::mem::zeroed();
        GetClientRect(self.parent, &mut r);
        let (w, h) = (r.right, r.bottom);
        let screen = GetDC(self.parent);
        let memory = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(memory, bitmap);
        BitBlt(memory, 0, 0, w, h, screen, 0, 0, SRCCOPY);
        SelectObject(memory, old);
        let mut info: BITMAPINFO = std::mem::zeroed();
        info.bmiHeader = BITMAPINFOHEADER { biSize: 40, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..std::mem::zeroed() };
        let mut pixels = vec![0u32; (w * h) as usize];
        assert_eq!(GetDIBits(memory, bitmap, 0, h as u32, pixels.as_mut_ptr() as *mut _, &mut info, DIB_RGB_COLORS), h);
        DeleteObject(bitmap);
        DeleteDC(memory);
        ReleaseDC(self.parent, screen);
        let mut file = format!("P6 {w} {h} 255\n").into_bytes();
        file.extend(pixels.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]));
        std::fs::write(format!("{path}.ppm"), file).unwrap();
    }
    pub unsafe fn resize(&self, w: u32, h: u32) { MoveWindow(self.parent, 0, 0, w as i32, h as i32, 1); }
    pub unsafe fn destroy(&self) { DestroyWindow(self.parent); }
}
