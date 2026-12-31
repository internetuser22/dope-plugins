//! The few Cairo calls the GUI needs, drawing into an in-memory BGRX image.

use std::ffi::{c_char, c_double, c_int, c_uchar, c_void, CString};

#[repr(C)]
#[derive(Default)]
struct TextExtents {
    x_bearing: c_double,
    y_bearing: c_double,
    width: c_double,
    height: c_double,
    x_advance: c_double,
    y_advance: c_double,
}

#[link(name = "cairo")]
extern "C" {
    fn cairo_image_surface_create(format: c_int, w: c_int, h: c_int) -> *mut c_void;
    fn cairo_surface_destroy(s: *mut c_void);
    fn cairo_surface_flush(s: *mut c_void);
    fn cairo_surface_mark_dirty(s: *mut c_void);
    fn cairo_pattern_create_linear(x0: c_double, y0: c_double, x1: c_double, y1: c_double) -> *mut c_void;
    fn cairo_pattern_add_color_stop_rgba(p: *mut c_void, o: c_double, r: c_double, g: c_double, b: c_double, a: c_double);
    fn cairo_pattern_destroy(p: *mut c_void);
    fn cairo_set_source(c: *mut c_void, p: *mut c_void);
    fn cairo_surface_status(s: *mut c_void) -> c_int;
    fn cairo_image_surface_get_data(s: *mut c_void) -> *mut c_uchar;
    fn cairo_image_surface_get_stride(s: *mut c_void) -> c_int;
    fn cairo_create(s: *mut c_void) -> *mut c_void;
    fn cairo_destroy(c: *mut c_void);
    fn cairo_save(c: *mut c_void);
    fn cairo_restore(c: *mut c_void);
    fn cairo_scale(c: *mut c_void, x: c_double, y: c_double);
    fn cairo_translate(c: *mut c_void, x: c_double, y: c_double);
    fn cairo_set_source_rgba(c: *mut c_void, r: c_double, g: c_double, b: c_double, a: c_double);
    fn cairo_rectangle(c: *mut c_void, x: c_double, y: c_double, w: c_double, h: c_double);
    fn cairo_new_path(c: *mut c_void);
    fn cairo_new_sub_path(c: *mut c_void);
    fn cairo_close_path(c: *mut c_void);
    fn cairo_move_to(c: *mut c_void, x: c_double, y: c_double);
    fn cairo_line_to(c: *mut c_void, x: c_double, y: c_double);
    fn cairo_arc(c: *mut c_void, x: c_double, y: c_double, r: c_double, a: c_double, b: c_double);
    fn cairo_fill(c: *mut c_void);
    fn cairo_stroke(c: *mut c_void);
    fn cairo_clip(c: *mut c_void);
    fn cairo_set_line_width(c: *mut c_void, w: c_double);
    fn cairo_set_line_cap(c: *mut c_void, cap: c_int);
    fn cairo_set_line_join(c: *mut c_void, join: c_int);
    fn cairo_set_dash(c: *mut c_void, d: *const c_double, n: c_int, offset: c_double);
    fn cairo_select_font_face(c: *mut c_void, family: *const c_char, slant: c_int, weight: c_int);
    fn cairo_set_font_size(c: *mut c_void, size: c_double);
    fn cairo_text_extents(c: *mut c_void, t: *const c_char, e: *mut TextExtents);
    fn cairo_show_text(c: *mut c_void, t: *const c_char);
}

pub type Rgb = u32;

#[derive(Clone, Copy, PartialEq)]
pub enum Align {
    Left,
    Center,
    Right,
}

pub struct Canvas {
    surface: *mut c_void,
    cr: *mut c_void,
    pub scale: f64,
    origin: std::cell::Cell<f64>,
    /// In pixels.
    pub size: (u32, u32),
}

fn split(c: Rgb) -> [f64; 3] {
    [16, 8, 0].map(|s| ((c >> s) & 255) as f64 / 255.0)
}

impl Canvas {
    pub fn new(w: u32, h: u32, scale: f64) -> Option<Self> {
        unsafe {
            let surface = cairo_image_surface_create(1, w as c_int, h as c_int); // RGB24
            if cairo_surface_status(surface) != 0 {
                cairo_surface_destroy(surface);
                return None;
            }
            let cr = cairo_create(surface);
            cairo_scale(cr, scale, scale);
            cairo_set_line_cap(cr, 1);
            cairo_set_line_join(cr, 1);
            Some(Self { surface, cr, scale, origin: Default::default(), size: (w, h) })
        }
    }
    /// Pixel pointer and stride, after flushing pending drawing.
    pub fn pixels(&self) -> (*mut c_uchar, i32) {
        unsafe {
            cairo_surface_flush(self.surface);
            (cairo_image_surface_get_data(self.surface), cairo_image_surface_get_stride(self.surface))
        }
    }
    /// Call after writing to `pixels` directly.
    pub fn touched(&self) {
        unsafe { cairo_surface_mark_dirty(self.surface) }
    }
    /// Move the zero of `y` down, for drawing one panel below another.
    pub fn set_origin(&self, y: f64) {
        let y = self.snap(y);
        unsafe { cairo_translate(self.cr, 0.0, y - self.origin.replace(y)) }
    }
    pub fn origin(&self) -> f64 {
        self.origin.get()
    }
    /// Round a logical coordinate to a whole pixel.
    pub fn snap(&self, v: f64) -> f64 {
        (v * self.scale).round() / self.scale
    }
    /// Vertical gradient from `y0` to `y1`.
    pub fn gradient(&self, y0: f64, y1: f64, from: (Rgb, f64), to: (Rgb, f64)) {
        unsafe {
            let p = cairo_pattern_create_linear(0.0, y0, 0.0, y1);
            for (at, (c, a)) in [(0.0, from), (1.0, to)] {
                let [r, g, b] = split(c);
                cairo_pattern_add_color_stop_rgba(p, at, r, g, b, a);
            }
            cairo_set_source(self.cr, p);
            cairo_pattern_destroy(p);
        }
    }
    pub fn color(&self, c: Rgb) {
        self.color_a(c, 1.0)
    }
    pub fn color_a(&self, c: Rgb, a: f64) {
        let [r, g, b] = split(c);
        unsafe { cairo_set_source_rgba(self.cr, r, g, b, a) }
    }
    pub fn rect(&self, x: f64, y: f64, w: f64, h: f64) {
        unsafe { cairo_rectangle(self.cr, x, y, w, h) }
    }
    pub fn rounded(&self, x: f64, y: f64, w: f64, h: f64, r: f64) {
        use std::f64::consts::{FRAC_PI_2, PI};
        unsafe {
            cairo_new_sub_path(self.cr);
            cairo_arc(self.cr, x + w - r, y + r, r, -FRAC_PI_2, 0.0);
            cairo_arc(self.cr, x + w - r, y + h - r, r, 0.0, FRAC_PI_2);
            cairo_arc(self.cr, x + r, y + h - r, r, FRAC_PI_2, PI);
            cairo_arc(self.cr, x + r, y + r, r, PI, PI + FRAC_PI_2);
            cairo_close_path(self.cr);
        }
    }
    pub fn arc(&self, x: f64, y: f64, r: f64, a: f64, b: f64) {
        unsafe {
            cairo_new_sub_path(self.cr);
            cairo_arc(self.cr, x, y, r, a, b)
        }
    }
    pub fn circle(&self, x: f64, y: f64, r: f64) {
        self.arc(x, y, r, 0.0, std::f64::consts::TAU)
    }
    pub fn move_to(&self, x: f64, y: f64) {
        unsafe { cairo_move_to(self.cr, x, y) }
    }
    pub fn line_to(&self, x: f64, y: f64) {
        unsafe { cairo_line_to(self.cr, x, y) }
    }
    pub fn line(&self, x0: f64, y0: f64, x1: f64, y1: f64, width: f64) {
        self.move_to(x0, y0);
        self.line_to(x1, y1);
        self.stroke(width);
    }
    /// Start a fresh path through the points (or continue the current one).
    pub fn polyline(&self, points: impl Iterator<Item = (f64, f64)>) {
        unsafe { cairo_new_path(self.cr) }
        for (x, y) in points {
            self.line_to(x, y);
        }
    }
    pub fn fill(&self) {
        unsafe { cairo_fill(self.cr) }
    }
    pub fn stroke(&self, width: f64) {
        unsafe {
            cairo_set_line_width(self.cr, width);
            cairo_stroke(self.cr)
        }
    }
    pub fn dash(&self, pattern: &[f64]) {
        unsafe { cairo_set_dash(self.cr, pattern.as_ptr(), pattern.len() as c_int, 0.0) }
    }
    pub fn clipped(&self, x: f64, y: f64, w: f64, h: f64, draw: impl FnOnce()) {
        unsafe {
            cairo_save(self.cr);
            cairo_new_path(self.cr);
            cairo_rectangle(self.cr, x, y, w, h);
            cairo_clip(self.cr);
        }
        draw();
        unsafe { cairo_restore(self.cr) }
    }
    /// `y` is the baseline. Returns the text's width.
    pub fn text(&self, x: f64, y: f64, size: f64, bold: bool, align: Align, s: &str) -> f64 {
        let Ok(s) = CString::new(s) else { return 0.0 };
        unsafe {
            // fontconfig substitutes the default sans if Roboto is missing
            cairo_select_font_face(self.cr, c"Roboto".as_ptr(), 0, bold as c_int);
            cairo_set_font_size(self.cr, size);
            let mut e = TextExtents::default();
            cairo_text_extents(self.cr, s.as_ptr(), &mut e);
            let dx = match align {
                Align::Left => 0.0,
                Align::Center => -e.x_advance / 2.0,
                Align::Right => -e.x_advance,
            };
            cairo_move_to(self.cr, x + dx, y);
            cairo_show_text(self.cr, s.as_ptr());
            cairo_new_path(self.cr);
            e.x_advance
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            cairo_destroy(self.cr);
            cairo_surface_destroy(self.surface);
        }
    }
}
