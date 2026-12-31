//! What the window shows and does, independent of X11.

use crate::job::{piece_paths, Job, Piece, Update};
use crate::player::Player;
use dope::gui::canvas::{Align, Canvas};
use dope::gui::lcd;
use dope::gui::tube::Tube;
use dope::gui::view::*;
use std::path::{Path, PathBuf};

pub const WIDTH: f64 = 960.0;
pub const HEIGHT: f64 = 620.0;
const NAMES: [&str; 7] = ["Kick", "Snare", "Toms", "Hi-hat", "Ride", "Crash", "Rest"];
const LANE: f64 = 62.0;
const WAVES: Rect = rect(116.0, 84.0, 734.0, LANE * 7.0);
const SCREEN_AREA: Rect = rect(24.0, 84.0, 912.0, LANE * 7.0);
const PLAY: Rect = rect(24.0, 548.0, 110.0, 48.0);
const FOLDER: Rect = rect(594.0, 558.0, 110.0, 28.0);
const AGAIN: Rect = rect(712.0, 558.0, 110.0, 28.0);
const DRAG_ALL: Rect = rect(830.0, 558.0, 106.0, 28.0);
const OPEN: Rect = rect(848.0, 11.0, 100.0, 24.0);
const CANCEL: Rect = rect(420.0, 400.0, 120.0, 30.0);

struct Loaded {
    pieces: Vec<PathBuf>,
    waves: Vec<Vec<[f32; 2]>>,
    /// Loudest sample of all pieces, the scale they are all drawn to.
    peak: f32,
    frames: usize,
    rate: u32,
    player: Player,
    solo: u32,
    mute: u32,
}

enum State {
    Empty,
    Working { job: Job, progress: Option<f64>, splitting: bool },
    Ready(Loaded),
}

/// Things only the window itself can do.
#[derive(Debug, PartialEq)]
pub enum Request {
    ChooseFile,
    Drag(Vec<PathBuf>),
    ShowFolder(PathBuf),
}

pub struct App {
    state: State,
    input: Option<PathBuf>,
    message: Option<String>,
    pointer: (f64, f64),
    /// Files that will be dragged out if the pointer moves far enough, and where it went down.
    grabbed: Option<(Vec<PathBuf>, f64, f64)>,
    seeking: bool,
    pub drop_hover: bool,
    tube: Tube,
    dirty: bool,
    shown_position: usize,
}

fn solo_pill(i: usize) -> Rect {
    rect(24.0, 84.0 + LANE * i as f64 + 30.0, 40.0, 20.0)
}
fn mute_pill(i: usize) -> Rect {
    rect(68.0, 84.0 + LANE * i as f64 + 30.0, 40.0, 20.0)
}
fn drag_pill(i: usize) -> Rect {
    rect(858.0, 84.0 + LANE * i as f64 + 18.0, 78.0, 26.0)
}

impl Loaded {
    fn new(pieces: Vec<Piece>) -> Self {
        let (frames, rate) = (pieces[0].wav.frames, pieces[0].wav.rate);
        let (mut paths, mut waves, mut wavs) = (Vec::new(), Vec::new(), Vec::new());
        for p in pieces {
            paths.push(p.path);
            waves.push(p.overview);
            wavs.push(p.wav);
        }
        let peak = waves.iter().flatten().flatten().fold(1e-4f32, |m, s| m.max(s.abs()));
        Self { pieces: paths, waves, peak, frames, rate, player: Player::new(wavs), solo: 0, mute: 0 }
    }
    fn audible(&self) -> u32 {
        (if self.solo != 0 { self.solo } else { u32::MAX }) & !self.mute
    }
    fn toggle(&mut self, i: usize, solo: bool) {
        *(if solo { &mut self.solo } else { &mut self.mute }) ^= 1 << i;
        self.player.set_audible(self.audible());
    }
    fn seek(&self, x: f64, y: f64) {
        let (at, _) = Tube::undistort((x - WAVES.x) / WAVES.w, ((y - WAVES.y) / WAVES.h).clamp(0.0, 1.0));
        self.player.seek((at.clamp(0.0, 1.0) * self.frames.saturating_sub(1) as f64) as usize);
    }
}

impl Default for App {
    fn default() -> Self {
        Self {
            state: State::Empty,
            input: None,
            message: None,
            pointer: (-1.0, -1.0),
            grabbed: None,
            seeking: false,
            drop_hover: false,
            tube: Tube::default(),
            dirty: true,
            shown_position: 0,
        }
    }
}

impl App {
    pub fn redraw(&mut self) {
        self.dirty = true;
    }

    pub fn say(&mut self, message: String) {
        self.message = Some(message);
        self.dirty = true;
    }

    pub fn status(&self) -> &'static str {
        match self.state {
            State::Empty => "empty",
            State::Working { .. } => "working",
            State::Ready(_) => "ready",
        }
    }

    /// Open a dropped or chosen file: earlier pieces if there are any, else split it.
    pub fn open(&mut self, input: PathBuf) {
        let input = std::path::absolute(&input).unwrap_or(input);
        self.dirty = true;
        if !input.is_file() {
            self.message = Some(format!("Not a file: {}", input.display()));
            return;
        }
        if piece_paths(&input).iter().all(|p| p.is_file()) {
            let job = Job::load(input.clone(), WAVES.w as usize);
            self.message = Some("These pieces are from an earlier split".into());
            self.state = State::Working { job, progress: None, splitting: false };
            self.input = Some(input);
        } else {
            // Some but not all present: leave them alone and let the splitter explain.
            self.split(input, false);
        }
    }

    fn split(&mut self, input: PathBuf, replace: bool) {
        self.message = None;
        self.state = State::Empty; // closes the player's files first
        match Job::split(input.clone(), replace, WAVES.w as usize) {
            Ok(job) => self.state = State::Working { job, progress: None, splitting: true },
            Err(e) => self.message = Some(e),
        }
        self.input = Some(input);
        self.dirty = true;
    }

    /// Take in background results.
    pub fn update(&mut self) {
        let mut done = None;
        if let State::Working { job, progress, .. } = &mut self.state {
            while let Some(u) = job.poll() {
                self.dirty = true;
                match u {
                    Update::Progress(f) => *progress = Some(f),
                    Update::Done(r) => done = Some(r),
                }
            }
        }
        match done {
            Some(Ok(pieces)) => self.state = State::Ready(Loaded::new(pieces)),
            Some(Err(e)) => {
                self.state = State::Empty;
                self.message = Some(e);
            }
            None => {}
        }
        if let State::Ready(l) = &self.state {
            let at = l.player.position();
            if at != self.shown_position || l.player.playing() {
                self.shown_position = at;
                self.dirty = true;
            }
            if let Some(e) = l.player.error() {
                let text = format!("Cannot play: {e}");
                if self.message.as_ref() != Some(&text) {
                    self.message = Some(text);
                    self.dirty = true;
                }
            }
        }
    }

    pub fn press(&mut self, x: f64, y: f64) -> Option<Request> {
        self.dirty = true;
        self.pointer = (x, y);
        if OPEN.has(x, y) {
            return Some(Request::ChooseFile);
        }
        match &mut self.state {
            State::Empty => return SCREEN_AREA.has(x, y).then_some(Request::ChooseFile),
            State::Working { splitting, .. } => {
                if *splitting && CANCEL.has(x, y) {
                    self.state = State::Empty;
                    self.message = Some("Cancelled".into());
                }
            }
            State::Ready(l) => {
                for i in 0..NAMES.len() {
                    if solo_pill(i).has(x, y) {
                        l.toggle(i, true);
                    } else if mute_pill(i).has(x, y) {
                        l.toggle(i, false);
                    } else if drag_pill(i).has(x, y) {
                        self.grabbed = Some((vec![l.pieces[i].clone()], x, y));
                    }
                }
                if DRAG_ALL.has(x, y) {
                    self.grabbed = Some((l.pieces.clone(), x, y));
                } else if WAVES.has(x, y) {
                    self.seeking = true;
                    l.seek(x, y);
                } else if PLAY.has(x, y) {
                    self.toggle_play();
                } else if FOLDER.has(x, y) {
                    return l.pieces[0].parent().map(|p| Request::ShowFolder(p.to_path_buf()));
                } else if AGAIN.has(x, y) {
                    if let Some(input) = self.input.clone() {
                        self.split(input, true);
                    }
                }
            }
        }
        None
    }

    pub fn motion(&mut self, x: f64, y: f64) -> Option<Request> {
        self.pointer = (x, y);
        if self.seeking {
            if let State::Ready(l) = &self.state {
                l.seek(x, y);
            }
        } else if self.grabbed.as_ref().is_some_and(|g| (x - g.1).hypot(y - g.2) > 5.0) {
            return self.grabbed.take().map(|g| Request::Drag(g.0));
        }
        self.dirty = true;
        None
    }

    pub fn release(&mut self) {
        self.seeking = false;
        self.grabbed = None;
        self.dirty = true;
    }

    pub fn toggle_play(&mut self) {
        if let State::Ready(l) = &self.state {
            if !l.player.playing() {
                self.message = None;
            }
            l.player.play(!l.player.playing());
            self.dirty = true;
        }
    }
    pub fn toggle_solo(&mut self, i: usize) {
        if let State::Ready(l) = &mut self.state {
            if i < NAMES.len() {
                l.toggle(i, true);
                self.dirty = true;
            }
        }
    }

    /// Returns true if anything was drawn.
    pub fn draw(&mut self, c: &Canvas, everything: bool) -> bool {
        if !std::mem::take(&mut self.dirty) && !everything {
            return false;
        }
        draw_frame(c, WIDTH, HEIGHT, "DOPE", "SPLIT");
        let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if let Some(input) = &self.input {
            c.color(LABEL);
            c.text(190.0, 28.0, 13.0, false, Align::Left, &shorten(&name(input), 80));
        }
        let hot = |r: Rect| r.has(self.pointer.0, self.pointer.1);
        pill(c, OPEN, "Open\u{2026}", false, hot(OPEN), false);
        let title = if matches!(self.state, State::Ready(_)) { "Pieces" } else { "Drum stem" };
        card(c, rect(12.0, 54.0, 936.0, 474.0), title);
        card(c, rect(12.0, 536.0, 936.0, 72.0), "");

        match &self.state {
            State::Ready(l) => {
                self.draw_waves(c, l);
                self.tube.apply(c, WAVES.x, WAVES.y, WAVES.w, WAVES.h);
                for (i, name) in NAMES.iter().enumerate() {
                    let top = 84.0 + LANE * i as f64;
                    let audible = l.audible() >> i & 1 == 1;
                    c.color(if audible { TEXT } else { SLATE });
                    c.text(24.0, top + 22.0, 13.0, true, Align::Left, name);
                    pill(c, solo_pill(i), "Solo", l.solo >> i & 1 == 1, hot(solo_pill(i)), false);
                    pill(c, mute_pill(i), "Mute", l.mute >> i & 1 == 1, hot(mute_pill(i)), true);
                    pill(c, drag_pill(i), "Drag out", false, hot(drag_pill(i)), false);
                }
                let playing = l.player.playing();
                pill(c, PLAY, if playing { "Stop" } else { "Play" }, playing, hot(PLAY), false);
                let clock = |frame: usize| {
                    let tenths = frame as u64 * 10 / l.rate as u64;
                    format!("{}:{:02}.{}", tenths / 600, tenths / 10 % 60, tenths % 10)
                };
                lcd::text(c, 154.0, 572.0, 3.0, Align::Left, ACCENT, 1.0, &clock(l.player.position()));
                c.color(LABEL);
                c.text(268.0, 577.0, 12.0, false, Align::Left, &format!("of {}", clock(l.frames)));
                pill(c, FOLDER, "Open folder", false, hot(FOLDER), false);
                pill(c, AGAIN, "Split again", false, hot(AGAIN), false);
                pill(c, DRAG_ALL, "Drag all", false, hot(DRAG_ALL), false);
                if let Some(m) = &self.message {
                    c.color(AMBER);
                    c.text(344.0, 577.0, 11.5, false, Align::Left, &shorten(m, 42));
                }
            }
            state => {
                let a = SCREEN_AREA;
                c.color(SCREEN);
                c.rect(a.x, a.y, a.w, a.h);
                c.fill();
                let middle = a.x + a.w / 2.0;
                let mut cancel = false;
                match state {
                    State::Working { progress, splitting: true, .. } => {
                        cancel = true;
                        let f = progress.unwrap_or(0.0);
                        lcd::text(c, middle, 250.0, 10.0, Align::Center, ACCENT, 1.0, &format!("{:.0}", f * 100.0));
                        let bar = rect(middle - 300.0, 320.0, 600.0, 16.0);
                        for k in 0..100 {
                            let on = (k as f64) < f * 100.0;
                            c.color_a(ACCENT, if on { 1.0 } else { 0.15 });
                            c.rect(bar.x + k as f64 * 6.0, bar.y, 4.0, bar.h);
                            c.fill();
                        }
                        c.color(LABEL);
                        let text = if progress.is_some() { "SPLITTING INTO PIECES" } else { "LOADING THE MODEL" };
                        c.text(middle, 366.0, 14.0, false, Align::Center, text);
                    }
                    State::Working { .. } => {
                        c.color(ACCENT);
                        c.text(middle, 300.0, 20.0, false, Align::Center, "OPENING THE PIECES");
                    }
                    _ => {
                        c.color(if self.drop_hover { AMBER } else { ACCENT });
                        c.dash(&[10.0, 8.0]);
                        c.rounded(a.x + 60.0, a.y + 50.0, a.w - 120.0, a.h - 100.0, 14.0);
                        c.stroke(if self.drop_hover { 3.0 } else { 1.6 });
                        c.dash(&[]);
                        let text = if self.drop_hover { "LET GO TO SPLIT IT" } else { "DROP A DRUM STEM HERE" };
                        c.text(middle, 290.0, 30.0, true, Align::Center, text);
                        c.color(LABEL);
                        c.text(middle, 322.0, 15.0, false, Align::Center, "or click to choose a file");
                    }
                }
                self.tube.apply(c, a.x, a.y, a.w, a.h);
                if cancel {
                    pill(c, CANCEL, "Cancel", false, hot(CANCEL), true);
                }
                let failed = matches!(state, State::Empty) && self.message.is_some();
                c.color(if failed { AMBER } else { LABEL });
                let hint = "Kick, snare, toms, hi-hat, ride and crash, saved in a folder next to the file";
                let text = self.message.as_deref().unwrap_or(hint);
                for (k, line) in wrap(text, 140).iter().take(2).enumerate() {
                    c.text(24.0, 568.0 + 18.0 * k as f64, 12.5, false, Align::Left, line);
                }
            }
        }
        true
    }

    fn draw_waves(&self, c: &Canvas, l: &Loaded) {
        c.clipped(WAVES.x, WAVES.y, WAVES.w, WAVES.h, || {
            c.color(SCREEN);
            c.rect(WAVES.x, WAVES.y, WAVES.w, WAVES.h);
            c.fill();
            for (i, wave) in l.waves.iter().enumerate() {
                let middle = WAVES.y + LANE * (i as f64 + 0.5);
                c.color(GRID);
                c.line(WAVES.x, middle + LANE / 2.0, WAVES.x + WAVES.w, middle + LANE / 2.0, 1.0);
                // One scale for all, so a quiet piece looks quiet.
                let y = |s: f32| middle - (s / l.peak) as f64 * LANE * 0.46;
                for (k, [lo, hi]) in wave.iter().enumerate() {
                    let (top, bottom) = (y(*hi), y(*lo));
                    c.rect(WAVES.x + k as f64, top, 1.0, (bottom - top).max(1.0));
                }
                c.color(if l.audible() >> i & 1 == 0 { 0x39424f } else if i == 6 { SLATE } else { ACCENT });
                c.fill();
            }
            let x = WAVES.x + l.player.position() as f64 / l.frames.max(1) as f64 * WAVES.w;
            c.color(AMBER);
            c.line(x, WAVES.y, x, WAVES.y + WAVES.h, 2.0);
        });
    }
}

fn shorten(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.into();
    }
    s.chars().take(max - 1).chain(['\u{2026}']).collect()
}

fn wrap(s: &str, width: usize) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in s.split_whitespace() {
        let last = lines.last_mut().unwrap();
        if !last.is_empty() && last.chars().count() + word.chars().count() >= width {
            lines.push(word.into());
        } else {
            if !last.is_empty() {
                last.push(' ');
            }
            last.push_str(word);
        }
    }
    lines
}
