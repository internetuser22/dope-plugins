//! 2D drawing into an in-memory BGRX image, the same on every system.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use tiny_skia as sk;

pub type Rgb = u32;

#[derive(Clone, Copy, PartialEq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy)]
enum Source {
    Solid(Rgb, f64),
    /// From one `y`, in pixels, to another
    Vertical(f64, f64, (Rgb, f64), (Rgb, f64)),
}

impl Source {
    /// Red, green and blue from 0 to 255, and opacity.
    fn at(&self, y: f64) -> [f32; 4] {
        let split = |c: Rgb| [16, 8, 0].map(|s| (c >> s & 255) as f32);
        match *self {
            Source::Solid(c, a) => {
                let [r, g, b] = split(c);
                [r, g, b, a.clamp(0.0, 1.0) as f32]
            }
            Source::Vertical(y0, y1, (c0, a0), (c1, a1)) => {
                let t = ((y - y0) / (y1 - y0)).clamp(0.0, 1.0) as f32;
                let (p, q) = (split(c0), split(c1));
                let mix = |a: f32, b: f32| a + (b - a) * t;
                [mix(p[0], q[0]), mix(p[1], q[1]), mix(p[2], q[2]), mix(a0 as f32, a1 as f32).clamp(0.0, 1.0)]
            }
        }
    }
    fn shader(&self) -> sk::Shader<'static> {
        // Red and blue trade places, which makes tiny-skia's RGBA the BGRX that windows want.
        let color = |c: Rgb, a: f64| {
            sk::Color::from_rgba8(c as u8, (c >> 8) as u8, (c >> 16) as u8, (a.clamp(0.0, 1.0) * 255.0).round() as u8)
        };
        match *self {
            Source::Solid(c, a) => sk::Shader::SolidColor(color(c, a)),
            Source::Vertical(y0, y1, (c0, a0), (c1, a1)) => sk::LinearGradient::new(
                sk::Point::from_xy(0.0, y0 as f32),
                sk::Point::from_xy(0.0, y1 as f32),
                vec![sk::GradientStop::new(0.0, color(c0, a0)), sk::GradientStop::new(1.0, color(c1, a1))],
                sk::SpreadMode::Pad,
                sk::Transform::identity(),
            )
            .unwrap_or(sk::Shader::SolidColor(color(c1, a1))),
        }
    }
}

/// Left, top, right and bottom, in pixels.
type Edges = [f64; 4];

struct State {
    pixmap: sk::Pixmap,
    path: sk::PathBuilder,
    /// Where the open part of the path is, if there is one
    open: bool,
    /// The path so far as plain rectangles, as long as it is nothing else
    rects: Option<Vec<Edges>>,
    source: Source,
    dash: Vec<f32>,
    clip: Option<Edges>,
    mask: Option<(Edges, Rc<sk::Mask>)>,
}

pub struct Canvas {
    state: RefCell<State>,
    type_: RefCell<Type>,
    pub scale: f64,
    origin: Cell<f64>,
    /// In pixels.
    pub size: (u32, u32),
}

/// How much of the pixel at `i` lies between `a` and `b`.
fn cover(i: i32, a: f64, b: f64) -> f32 {
    ((i as f64 + 1.0).min(b) - (i as f64).max(a)).clamp(0.0, 1.0) as f32
}

fn blend(p: &mut [u8], [r, g, b, a]: [f32; 4], cover: f32) {
    let k = a * cover;
    for (p, v) in p.iter_mut().zip([b, g, r]) {
        *p = (*p as f32 + (v - *p as f32) * k + 0.5) as u8;
    }
}

impl State {
    /// Everything drawn is cut off here.
    fn bounds(&self) -> Edges {
        let all = [0.0, 0.0, self.pixmap.width() as f64, self.pixmap.height() as f64];
        self.clip.map_or(all, |c| intersect(c, all))
    }
    /// Rectangles are most of what there is to draw, so they get their exact and quick way.
    fn fill_rect(&mut self, r: Edges) {
        let [x0, y0, x1, y1] = intersect(r, self.bounds());
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let stride = self.pixmap.width() as usize * 4;
        let source = self.source;
        let data = self.pixmap.data_mut();
        for y in y0.floor() as i32..y1.ceil() as i32 {
            let color = source.at(y as f64 + 0.5);
            let v = cover(y, y0, y1);
            for x in x0.floor() as i32..x1.ceil() as i32 {
                let i = y as usize * stride + x as usize * 4;
                blend(&mut data[i..i + 3], color, v * cover(x, x0, x1));
            }
        }
    }
    fn mask(&mut self) -> Option<Rc<sk::Mask>> {
        let clip = self.clip?;
        match &self.mask {
            Some((c, m)) if *c == clip => Some(m.clone()),
            _ => {
                let mut m = sk::Mask::new(self.pixmap.width(), self.pixmap.height())?;
                let [x0, y0, x1, y1] = self.bounds();
                let w = self.pixmap.width() as usize;
                for y in y0.floor() as i32..y1.ceil() as i32 {
                    for x in x0.floor() as i32..x1.ceil() as i32 {
                        m.data_mut()[y as usize * w + x as usize] = (cover(x, x0, x1) * cover(y, y0, y1) * 255.0 + 0.5) as u8;
                    }
                }
                let m = Rc::new(m);
                self.mask = Some((clip, m.clone()));
                Some(m)
            }
        }
    }
    fn paint(&mut self, draw: impl FnOnce(&mut sk::Pixmap, &sk::Path, &sk::Paint, Option<&sk::Mask>)) {
        self.open = false;
        self.rects = Some(vec![]);
        let Some(path) = std::mem::take(&mut self.path).finish() else { return };
        let paint = sk::Paint { shader: self.source.shader(), ..Default::default() };
        let mask = self.mask();
        draw(&mut self.pixmap, &path, &paint, mask.as_deref());
    }
    fn clear_path(&mut self) {
        self.path.clear();
        self.open = false;
        self.rects = Some(vec![]);
    }
}

fn intersect(a: Edges, b: Edges) -> Edges {
    [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]).max(a[0].max(b[0])), a[3].min(b[3]).max(a[1].max(b[1]))]
}

impl Canvas {
    pub fn new(w: u32, h: u32, scale: f64) -> Option<Self> {
        let mut pixmap = sk::Pixmap::new(w, h)?;
        pixmap.fill(sk::Color::BLACK);
        let state = State {
            pixmap,
            path: Default::default(),
            open: false,
            rects: Some(vec![]),
            source: Source::Solid(0, 1.0),
            dash: vec![],
            clip: None,
            mask: None,
        };
        Some(Self { state: state.into(), type_: Type::new()?.into(), scale, origin: Default::default(), size: (w, h) })
    }
    /// The image, one `0xffRRGGBB` per pixel without gaps between rows.
    pub fn with_pixels<R>(&self, f: impl FnOnce(&mut [u32]) -> R) -> R {
        let mut s = self.state.borrow_mut();
        let data = s.pixmap.data_mut();
        // SAFETY: any bytes are valid as u32; the part that is not aligned is checked to be empty.
        let (before, pixels, after) = unsafe { data.align_to_mut::<u32>() };
        assert!(before.is_empty() && after.is_empty());
        f(pixels)
    }
    /// Move the zero of `y` down, for drawing one panel below another.
    pub fn set_origin(&self, y: f64) {
        self.origin.set(self.snap(y));
    }
    pub fn origin(&self) -> f64 {
        self.origin.get()
    }
    /// Round a logical coordinate to a whole pixel.
    pub fn snap(&self, v: f64) -> f64 {
        (v * self.scale).round() / self.scale
    }
    fn device(&self, x: f64, y: f64) -> (f64, f64) {
        (x * self.scale, (y + self.origin.get()) * self.scale)
    }
    fn edges(&self, x: f64, y: f64, w: f64, h: f64) -> Edges {
        let ((x0, y0), (x1, y1)) = (self.device(x, y), self.device(x + w, y + h));
        // Undo rounding errors of snapped coordinates.
        [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)].map(|v| if (v - v.round()).abs() < 1e-6 { v.round() } else { v })
    }
    /// Vertical gradient from `y0` to `y1`.
    pub fn gradient(&self, y0: f64, y1: f64, from: (Rgb, f64), to: (Rgb, f64)) {
        self.state.borrow_mut().source = Source::Vertical(self.device(0.0, y0).1, self.device(0.0, y1).1, from, to);
    }
    pub fn color(&self, c: Rgb) {
        self.color_a(c, 1.0)
    }
    pub fn color_a(&self, c: Rgb, a: f64) {
        self.state.borrow_mut().source = Source::Solid(c, a);
    }
    pub fn rect(&self, x: f64, y: f64, w: f64, h: f64) {
        let e = self.edges(x, y, w, h);
        let mut s = self.state.borrow_mut();
        if let Some(r) = &mut s.rects {
            r.push(e);
        }
        let [x0, y0, x1, y1] = e.map(|v| v as f32);
        s.path.move_to(x0, y0);
        for (x, y) in [(x1, y0), (x1, y1), (x0, y1)] {
            s.path.line_to(x, y);
        }
        s.path.close();
        s.open = false;
    }
    pub fn rounded(&self, x: f64, y: f64, w: f64, h: f64, r: f64) {
        use std::f64::consts::{FRAC_PI_2, PI};
        self.arc(x + w - r, y + r, r, -FRAC_PI_2, 0.0);
        self.bend(x + w - r, y + h - r, r, 0.0, FRAC_PI_2);
        self.bend(x + r, y + h - r, r, FRAC_PI_2, PI);
        self.bend(x + r, y + r, r, PI, PI + FRAC_PI_2);
        let mut s = self.state.borrow_mut();
        s.path.close();
        s.open = false;
    }
    /// Continue the path along an arc, clockwise from `a` to `b`.
    fn bend(&self, x: f64, y: f64, r: f64, a: f64, b: f64) {
        self.line_to(x + r * a.cos(), y + r * a.sin());
        let n = ((b - a).abs() / std::f64::consts::FRAC_PI_4).ceil().max(1.0);
        let step = (b - a) / n;
        let k = 4.0 / 3.0 * (step / 4.0).tan() * r;
        let mut s = self.state.borrow_mut();
        for i in 0..n as usize {
            let (p, q) = (a + step * i as f64, a + step * (i + 1) as f64);
            let at = |t: f64, side: f64| {
                let (x, y) = self.device(x + r * t.cos() - side * t.sin(), y + r * t.sin() + side * t.cos());
                (x as f32, y as f32)
            };
            let ((x1, y1), (x2, y2), (x3, y3)) = (at(p, k), at(q, -k), at(q, 0.0));
            s.path.cubic_to(x1, y1, x2, y2, x3, y3);
        }
    }
    pub fn arc(&self, x: f64, y: f64, r: f64, a: f64, b: f64) {
        self.state.borrow_mut().open = false;
        // Like Cairo's: always the long way round if `b` lies before `a`
        let b = if b < a { b + ((a - b) / std::f64::consts::TAU).ceil() * std::f64::consts::TAU } else { b };
        self.bend(x, y, r, a, b);
    }
    pub fn circle(&self, x: f64, y: f64, r: f64) {
        self.arc(x, y, r, 0.0, std::f64::consts::TAU)
    }
    pub fn move_to(&self, x: f64, y: f64) {
        let (x, y) = self.device(x, y);
        let mut s = self.state.borrow_mut();
        s.path.move_to(x as f32, y as f32);
        (s.open, s.rects) = (true, None);
    }
    pub fn line_to(&self, x: f64, y: f64) {
        if !self.state.borrow().open {
            return self.move_to(x, y);
        }
        let (x, y) = self.device(x, y);
        self.state.borrow_mut().path.line_to(x as f32, y as f32);
    }
    pub fn line(&self, x0: f64, y0: f64, x1: f64, y1: f64, width: f64) {
        self.move_to(x0, y0);
        self.line_to(x1, y1);
        self.stroke(width);
    }
    /// Start a fresh path through the points (or continue the current one).
    pub fn polyline(&self, points: impl Iterator<Item = (f64, f64)>) {
        self.state.borrow_mut().clear_path();
        for (x, y) in points {
            self.line_to(x, y);
        }
    }
    pub fn fill(&self) {
        let mut s = self.state.borrow_mut();
        if let Some(rects) = s.rects.take() {
            for r in rects {
                s.fill_rect(r);
            }
            return s.clear_path();
        }
        s.paint(|map, path, paint, mask| {
            map.fill_path(path, paint, sk::FillRule::Winding, sk::Transform::identity(), mask);
        });
    }
    pub fn stroke(&self, width: f64) {
        let mut s = self.state.borrow_mut();
        let stroke = sk::Stroke {
            width: (width * self.scale) as f32,
            line_cap: sk::LineCap::Round,
            line_join: sk::LineJoin::Round,
            dash: sk::StrokeDash::new(s.dash.clone(), 0.0),
            ..Default::default()
        };
        s.paint(|map, path, paint, mask| {
            map.stroke_path(path, paint, &stroke, sk::Transform::identity(), mask);
        });
    }
    /// Lengths of lines and gaps by turns; nothing for unbroken lines.
    pub fn dash(&self, pattern: &[f64]) {
        let mut dash: Vec<f32> = pattern.iter().map(|v| (v * self.scale) as f32).collect();
        if dash.len() % 2 == 1 {
            dash.extend_from_within(..);
        }
        self.state.borrow_mut().dash = dash;
    }
    pub fn clipped(&self, x: f64, y: f64, w: f64, h: f64, draw: impl FnOnce()) {
        let edges = self.edges(x, y, w, h);
        let before = {
            let mut s = self.state.borrow_mut();
            s.clear_path();
            let clip = s.clip.map_or(edges, |c| intersect(c, edges));
            (s.clip.replace(clip), s.source, s.dash.clone())
        };
        draw();
        let mut s = self.state.borrow_mut();
        (s.clip, s.source, s.dash) = before;
    }
    /// `y` is the baseline. Returns the text's width.
    pub fn text(&self, x: f64, y: f64, size: f64, bold: bool, align: Align, text: &str) -> f64 {
        let mut fonts = self.type_.borrow_mut();
        let glyphs: Vec<Rc<Glyph>> = text.chars().map(|c| fonts.glyph(c, size * self.scale, bold)).collect();
        let width: f64 = glyphs.iter().map(|g| g.advance).sum();
        let shift = match align {
            Align::Left => 0.0,
            Align::Center => width / 2.0,
            Align::Right => width,
        };
        let (x, y) = self.device(x, y);
        let (mut x, y) = ((x - shift).round(), y.round() as i32);
        let s = &mut *self.state.borrow_mut();
        let bounds = s.bounds();
        let [x0, y0, x1, y1] = [bounds[0].floor(), bounds[1].floor(), bounds[2].ceil(), bounds[3].ceil()].map(|v| v as i32);
        let stride = s.pixmap.width() as i32;
        for g in glyphs {
            let (left, top) = (x as i32 + g.left, y + g.top);
            for (row, line) in g.cover.chunks_exact(g.width.max(1)).enumerate() {
                let py = top + row as i32;
                if py < y0 || py >= y1 {
                    continue;
                }
                let color = s.source.at(py as f64 + 0.5);
                for (k, &v) in line.iter().enumerate() {
                    let px = left + k as i32;
                    if v > 0.0 && px >= x0 && px < x1 {
                        let i = (py * stride + px) as usize * 4;
                        let edge = cover(px, bounds[0], bounds[2]) * cover(py, bounds[1], bounds[3]);
                        blend(&mut s.pixmap.data_mut()[i..i + 3], color, v * edge);
                    }
                }
            }
            x += g.advance;
        }
        s.clear_path();
        width / self.scale
    }
}

/// A letter at one size: how much of each pixel it covers.
struct Glyph {
    left: i32,
    top: i32,
    width: usize,
    cover: Vec<f32>,
    /// Whole pixels, so that letters stay crisp and evenly spaced
    advance: f64,
}

struct Type {
    /// Regular and bold
    faces: [ttf_parser::Face<'static>; 2],
    glyphs: HashMap<(char, u32, bool), Rc<Glyph>>,
}

impl Type {
    fn new() -> Option<Self> {
        let face = |data| ttf_parser::Face::parse(data, 0).ok();
        Some(Self {
            faces: [
                face(include_bytes!("../../assets/Roboto-Medium.ttf"))?,
                face(include_bytes!("../../assets/Roboto-Bold.ttf"))?,
            ],
            glyphs: HashMap::new(),
        })
    }
    fn glyph(&mut self, c: char, size: f64, bold: bool) -> Rc<Glyph> {
        let faces = &self.faces;
        let make = || Rc::new(Glyph::new(&faces[bold as usize], c, size));
        self.glyphs.entry((c, (size * 64.0).round() as u32, bold)).or_insert_with(make).clone()
    }
}

impl Glyph {
    fn new(face: &ttf_parser::Face, c: char, size: f64) -> Self {
        let id = face.glyph_index(c).unwrap_or(ttf_parser::GlyphId(0));
        let k = size as f32 / face.units_per_em() as f32;
        let advance = (face.glyph_hor_advance(id).unwrap_or(0) as f32 * k).round() as f64;
        // Stretch the letters a little so that their tops, as well as the baseline, fall on whole pixels.
        let grid = [face.x_height(), face.capital_height()].map(|h| h.unwrap_or(0) as f32).map(|h| (h, (h * k).round().max(1.0)));
        let mut lines = Outline { k, grid, points: vec![], first: (0.0, 0.0), at: (0.0, 0.0) };
        if face.outline_glyph(id, &mut lines).is_none() || lines.points.is_empty() {
            return Self { left: 0, top: 0, width: 0, cover: vec![], advance };
        }
        let points = lines.points.iter().flat_map(|l| [l.0, l.1]);
        let (mut lo, mut hi) = ((f32::MAX, f32::MAX), (f32::MIN, f32::MIN));
        for (x, y) in points {
            (lo, hi) = ((lo.0.min(x), lo.1.min(y)), (hi.0.max(x), hi.1.max(y)));
        }
        let (left, top) = (lo.0.floor(), lo.1.floor());
        let (width, height) = ((hi.0.ceil() - left) as usize + 1, (hi.1.ceil() - top) as usize + 1);
        let mut raster = ab_glyph_rasterizer::Rasterizer::new(width, height);
        let at = |(x, y): (f32, f32)| ab_glyph_rasterizer::point(x - left, y - top);
        for &(a, b) in &lines.points {
            raster.draw_line(at(a), at(b));
        }
        let mut cover = vec![0.0; width * height];
        raster.for_each_pixel(|i, v| cover[i] = v.min(1.0));
        Self { left: left as i32, top: top as i32, width, cover, advance }
    }
}

type Point = (f32, f32);

/// Collects a letter's outline as short lines in pixels, `y` pointing down.
struct Outline {
    k: f32,
    /// Heights in font units and where they go
    grid: [(f32, f32); 2],
    points: Vec<(Point, Point)>,
    first: Point,
    at: Point,
}

impl Outline {
    fn place(&self, (x, y): Point) -> Point {
        let [(h0, p0), (h1, p1)] = self.grid;
        let y = if y <= 0.0 || h0 <= 0.0 || h1 <= h0 {
            y * self.k
        } else if y <= h0 {
            y / h0 * p0
        } else if y <= h1 {
            p0 + (y - h0) / (h1 - h0) * (p1 - p0)
        } else {
            p1 + (y - h1) * self.k
        };
        (x * self.k, -y)
    }
    fn to(&mut self, p: Point) {
        self.points.push((self.place(self.at), self.place(p)));
        self.at = p;
    }
    fn curve(&mut self, f: impl Fn(f32) -> Point) {
        for i in 1..=8 {
            self.to(f(i as f32 / 8.0));
        }
    }
}

impl ttf_parser::OutlineBuilder for Outline {
    fn move_to(&mut self, x: f32, y: f32) {
        (self.first, self.at) = ((x, y), (x, y));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.to((x, y));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let a = self.at;
        self.curve(|t| {
            let f = |a: f32, b: f32, c: f32| (1.0 - t) * (1.0 - t) * a + 2.0 * t * (1.0 - t) * b + t * t * c;
            (f(a.0, x1, x), f(a.1, y1, y))
        });
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let a = self.at;
        self.curve(|t| {
            let u = 1.0 - t;
            let f = |a: f32, b: f32, c: f32, d: f32| u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d;
            (f(a.0, x1, x2, x), f(a.1, y1, y2, y))
        });
    }
    fn close(&mut self) {
        self.to(self.first);
    }
}
