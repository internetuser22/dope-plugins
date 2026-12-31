//! The preset bar along the top of every window, over the plugin's own panel.

use super::canvas::{Align, Canvas};
use super::view::*;
use super::Panel;
use crate::params::Values;
use crate::presets::{apply, tidy, Store, DEFAULT, LONGEST};
use crate::shared::Shared;
use std::sync::Arc;

pub const BAR_HEIGHT: f64 = 34.0;
const BACKWARD: Rect = rect(12.0, 6.0, 26.0, 22.0);
const FORWARD: Rect = rect(42.0, 6.0, 26.0, 22.0);
const NAME: Rect = rect(74.0, 6.0, 300.0, 22.0);
const SAVE: Rect = rect(382.0, 6.0, 70.0, 22.0);
const SAVE_AS: Rect = rect(458.0, 6.0, 80.0, 22.0);
const ROW: f64 = 24.0;

pub enum Key {
    Text(char),
    Erase,
    Enter,
    Escape,
}

#[derive(PartialEq)]
enum Mode {
    Shut,
    /// The list, scrolled down by this many rows; the preset one more click would delete.
    List { from: usize, doomed: Option<String> },
    /// Typing a name. `fresh`: still the suggestion, which typing replaces. `replace`: asked already.
    Naming { text: String, fresh: bool, replace: bool },
}

pub struct Bar {
    shared: Arc<Shared>,
    store: Option<Store>,
    panel: Box<dyn Panel>,
    size: (f64, f64),
    mode: Mode,
    names: Vec<String>,
    /// The chosen preset's settings, to tell whether they have been changed since.
    chosen: Option<Values>,
    changed: bool,
    problem: Option<String>,
    pointer: (f64, f64),
    below: bool,
    seen_version: u32,
    dirty: bool,
    /// Something lay over the panel and has gone.
    uncover: bool,
}

impl Bar {
    /// `size` is the whole window's.
    pub fn new(shared: Arc<Shared>, store: Option<Store>, panel: Box<dyn Panel>, size: (f64, f64)) -> Self {
        Self {
            shared,
            store,
            panel,
            size,
            mode: Mode::Shut,
            names: vec![],
            chosen: None,
            changed: false,
            problem: None,
            pointer: (-1.0, -1.0),
            below: false,
            seen_version: 0,
            dirty: true,
            uncover: false,
        }
    }
    fn naming(&self) -> bool {
        matches!(self.mode, Mode::Naming { .. })
    }
    fn current(&self) -> String {
        self.shared.preset.lock().map(|n| n.clone()).unwrap_or_default()
    }
    fn choose(&mut self, name: &str, values: Option<Values>) {
        if let Ok(mut n) = self.shared.preset.lock() {
            *n = name.to_string();
        }
        self.chosen = values;
        self.changed = false;
        self.dirty = true;
    }
    /// Follow the settings, whoever changes them.
    fn follow(&mut self) {
        let version = self.shared.version();
        if version == self.seen_version {
            return;
        }
        self.seen_version = version;
        let Some(store) = &self.store else { return };
        let (now, name) = (self.shared.all(), self.current());
        if name.is_empty() {
            // A new window, or a project that has just been loaded
            let name = store.recognise(&now).unwrap_or_else(|| "Unsaved settings".into());
            let values = store.load(&name, &now).ok();
            return self.choose(&name, values);
        }
        if self.chosen.is_none() {
            self.chosen = store.load(&name, &now).ok();
        }
        let changed = self.chosen.as_ref().is_some_and(|c| !store.same(c, &now));
        if changed != self.changed {
            self.changed = changed;
            self.dirty = true;
        }
    }
    fn shut(&mut self) {
        if self.mode != Mode::Shut {
            self.uncover |= matches!(self.mode, Mode::List { .. });
            self.mode = Mode::Shut;
        }
        self.dirty = true;
    }
    fn load(&mut self, name: &str) {
        let Some(store) = &self.store else { return };
        match store.load(name, &self.shared.all()) {
            Ok(values) => {
                self.panel.release();
                apply(&self.shared, &values);
                self.problem = None;
                self.choose(name, Some(values));
            }
            Err(e) => self.problem = Some(e),
        }
        self.dirty = true;
    }
    fn step(&mut self, by: isize) {
        let Some(store) = &self.store else { return };
        let names: Vec<String> = std::iter::once(DEFAULT.to_string()).chain(store.list()).collect();
        let n = names.len() as isize;
        let next = match names.iter().position(|x| *x == self.current()) {
            Some(i) => (i as isize + by).rem_euclid(n),
            None if by > 0 => 0,
            None => n - 1,
        };
        self.load(&names[next as usize]);
    }
    fn save(&mut self, name: &str) {
        let Some(store) = &self.store else { return };
        let values = self.shared.all();
        match store.save(name, &values) {
            Ok(()) => {
                self.problem = None;
                self.shut();
                self.choose(name, Some(values));
            }
            Err(e) => {
                self.problem = Some(format!("Not saved: {e}"));
                self.shut();
            }
        }
    }
    /// A preset of the user's own that the settings came from.
    fn own(&self) -> Option<String> {
        let name = self.current();
        self.store.as_ref().filter(|s| tidy(&name).as_deref() == Some(&name[..]) && s.exists(&name)).map(|_| name)
    }
    fn ask_name(&mut self) {
        let Some(store) = &self.store else { return };
        let free = (1..).map(|i| format!("Preset {i}")).find(|n| !store.exists(n)).unwrap_or_default();
        self.shut();
        self.problem = None;
        self.mode = Mode::Naming { text: free, fresh: true, replace: false };
    }
    fn finish_name(&mut self) {
        let Mode::Naming { text, replace, .. } = &mut self.mode else { return };
        self.dirty = true;
        let Some(name) = tidy(text) else {
            self.problem = Some("Type another name".into());
            return;
        };
        if self.store.as_ref().is_some_and(|s| s.exists(&name)) && !*replace {
            *replace = true;
            return;
        }
        self.save(&name);
    }
    fn enter(&mut self, key: Key) {
        self.dirty = true;
        let Mode::Naming { text, fresh, replace } = &mut self.mode else { return self.panel.key(key) };
        self.problem = None;
        match key {
            Key::Enter => return self.finish_name(),
            Key::Escape => return self.shut(),
            Key::Erase if *fresh => text.clear(),
            Key::Erase => {
                text.pop();
            }
            Key::Text(c) => {
                if *fresh {
                    text.clear();
                }
                if text.chars().count() < LONGEST {
                    text.push(c);
                }
            }
        }
        (*fresh, *replace) = (false, false);
    }

    fn rows(&self) -> usize {
        (((self.size.1 - BAR_HEIGHT - 60.0) / ROW) as usize).min(14).min(self.names.len())
    }
    fn list_area(&self) -> Rect {
        rect(NAME.x, BAR_HEIGHT - 2.0, 464.0, self.rows() as f64 * ROW + 32.0)
    }
    /// Which row is at `y`, and whether `x` is on its Delete.
    fn row_at(&self, x: f64, y: f64) -> Option<(usize, bool)> {
        let Mode::List { from, .. } = self.mode else { return None };
        let a = self.list_area();
        let row = ((y - a.y - 5.0) / ROW).floor();
        (a.has(x, y) && row >= 0.0 && (row as usize) < self.rows())
            .then(|| (from + row as usize, x > a.x + a.w - 78.0))
    }

    fn draw_bar(&self, c: &Canvas) {
        c.color(TRACK);
        c.rect(0.0, 0.0, self.size.0, BAR_HEIGHT);
        c.fill();
        c.color(BORDER);
        c.rect(0.0, BAR_HEIGHT - 1.0, self.size.0, 1.0);
        c.fill();
        let hot = |r: Rect| r.has(self.pointer.0, self.pointer.1);
        for (area, way) in [(BACKWARD, -1.0), (FORWARD, 1.0)] {
            pill(c, area, "", false, hot(area), false);
            let (x, y) = (area.x + area.w / 2.0, area.y + area.h / 2.0);
            c.color(TEXT);
            c.polyline([(x - 2.0 * way, y - 4.5), (x + 2.5 * way, y), (x - 2.0 * way, y + 4.5)].into_iter());
            c.stroke(1.6);
        }
        let open = self.mode != Mode::Shut;
        c.color(SCREEN);
        c.rounded(NAME.x + 0.5, NAME.y + 0.5, NAME.w - 1.0, NAME.h - 1.0, 4.0);
        c.fill();
        c.color(if open { ACCENT } else if hot(NAME) { SLATE } else { BORDER });
        c.rounded(NAME.x + 0.5, NAME.y + 0.5, NAME.w - 1.0, NAME.h - 1.0, 4.0);
        c.stroke(1.0);
        let (x, y) = (NAME.x + 10.0, NAME.y + 15.5);
        c.clipped(NAME.x, NAME.y, NAME.w - 24.0, NAME.h, || {
            if let Mode::Naming { text, fresh, .. } = &self.mode {
                c.color(if *fresh { SLATE } else { TEXT });
                let width = c.text(x, y, 13.0, false, Align::Left, text);
                c.color(ACCENT);
                c.rect(x + if *fresh { -3.0 } else { width + 1.5 }, NAME.y + 4.5, 1.5, 13.0);
                c.fill();
            } else {
                let name = self.current();
                c.color(TEXT);
                c.text(x, y, 13.0, false, Align::Left, &if self.changed { format!("{name} *") } else { name });
            }
        });
        if !self.naming() {
            let (x, y) = (NAME.x + NAME.w - 14.0, NAME.y + NAME.h / 2.0);
            c.color(LABEL);
            c.polyline([(x - 4.0, y - 2.0), (x, y + 2.5), (x + 4.0, y - 2.0)].into_iter());
            c.stroke(1.6);
        }
        let asked = matches!(self.mode, Mode::Naming { replace: true, .. });
        let (left, right) = if self.naming() { (if asked { "Replace" } else { "Save" }, "Cancel") } else { ("Save", "Save as") };
        let ready = self.naming() || self.changed || self.own().is_none();
        pill(c, SAVE, left, self.naming(), ready && hot(SAVE), asked);
        pill(c, SAVE_AS, right, false, hot(SAVE_AS), false);
        let note = match (&self.problem, asked) {
            (Some(p), _) => p.as_str(),
            (None, true) => "Name in use",
            (None, false) => "",
        };
        c.color(CORAL);
        c.clipped(SAVE_AS.x + SAVE_AS.w, 0.0, self.size.0 - SAVE_AS.x - SAVE_AS.w, BAR_HEIGHT, || {
            c.text(SAVE_AS.x + SAVE_AS.w + 10.0, y, 12.0, false, Align::Left, note);
        });
    }
    fn draw_list(&self, c: &Canvas) {
        let Mode::List { from, doomed } = &self.mode else { return };
        let a = self.list_area();
        panel(c, a, TILE, SLATE);
        let (current, under) = (self.current(), self.row_at(self.pointer.0, self.pointer.1));
        for (row, name) in self.names.iter().enumerate().skip(*from).take(self.rows()) {
            let y = a.y + 5.0 + (row - from) as f64 * ROW;
            let here = under.filter(|u| u.0 == row);
            if here.is_some() {
                c.color(0x2d333d);
                c.rounded(a.x + 5.0, y, a.w - 10.0, ROW, 4.0);
                c.fill();
            }
            c.color(if *name == current { ACCENT } else { TEXT });
            c.text(a.x + 14.0, y + 16.5, 13.0, false, Align::Left, name);
            let sure = doomed.as_ref() == Some(name);
            if name != DEFAULT && (here.is_some() || sure) {
                c.color(if sure || here.is_some_and(|h| h.1) { CORAL } else { LABEL });
                c.text(a.x + a.w - 16.0, y + 16.5, 11.5, false, Align::Right, if sure { "SURE?" } else { "DELETE" });
            }
        }
        // Where the files are, for sharing and backups
        let folder = self.store.as_ref().map(|s| s.folder.display().to_string()).unwrap_or_default();
        let folder = match std::env::var("HOME") {
            Ok(home) if home.len() > 1 && folder.starts_with(&home) => format!("~{}", &folder[home.len()..]),
            _ => folder,
        };
        c.clipped(a.x, a.y, a.w - 60.0, a.h, || {
            c.color(LABEL);
            c.text(a.x + 14.0, a.y + a.h - 10.0, 10.5, false, Align::Left, &folder);
        });
        if self.names.len() > self.rows() {
            let shown = format!("{}\u{2013}{} of {}", from + 1, from + self.rows(), self.names.len());
            c.color(LABEL);
            c.text(a.x + a.w - 14.0, a.y + a.h - 10.0, 10.5, false, Align::Right, &shown);
        }
    }

    fn press_list(&mut self, x: f64, y: f64) {
        let Some((row, delete)) = self.row_at(x, y) else {
            if !self.list_area().has(x, y) {
                self.shut();
            }
            return;
        };
        let name = self.names[row].clone();
        if !delete || name == DEFAULT {
            self.shut();
            return self.load(&name);
        }
        let Mode::List { from, doomed } = &mut self.mode else { return };
        if doomed.as_ref() != Some(&name) {
            *doomed = Some(name);
            return;
        }
        *doomed = None;
        let Some(store) = &self.store else { return };
        match store.delete(&name) {
            Ok(()) => {
                self.names.remove(row);
                *from = 0;
                self.uncover = true; // the list has become shorter
                if self.current() == name {
                    self.choose("Unsaved settings", None);
                }
            }
            Err(e) => self.problem = Some(format!("Not deleted: {e}")),
        }
    }
}

impl Panel for Bar {
    fn typing(&self) -> bool {
        self.naming() || self.panel.typing()
    }
    fn key(&mut self, key: Key) {
        self.enter(key);
    }
    fn settle(&mut self) {
        self.panel.settle();
    }
    fn press(&mut self, x: f64, y: f64, double: bool) {
        self.pointer = (x, y);
        if y < BAR_HEIGHT || self.mode != Mode::Shut {
            self.panel.settle();
        }
        if matches!(self.mode, Mode::List { .. }) && !NAME.has(x, y) {
            self.dirty = true;
            let outside = y < BAR_HEIGHT - 2.0;
            self.press_list(x, y);
            if !outside {
                return;
            }
        }
        if y >= BAR_HEIGHT {
            if self.naming() {
                return self.shut();
            }
            self.below = true;
            return self.panel.press(x, y - BAR_HEIGHT, double);
        }
        self.dirty = true;
        let hit = |r: Rect| r.has(x, y);
        if self.naming() {
            if hit(SAVE) {
                self.finish_name();
            } else if !hit(NAME) {
                self.shut();
            }
        } else if hit(NAME) {
            if self.mode != Mode::Shut {
                return self.shut();
            }
            let Some(store) = &self.store else { return };
            self.names = std::iter::once(DEFAULT.to_string()).chain(store.list()).collect();
            self.problem = None;
            self.mode = Mode::List { from: 0, doomed: None };
        } else if hit(BACKWARD) {
            self.step(-1);
        } else if hit(FORWARD) {
            self.step(1);
        } else if hit(SAVE) {
            match self.own() {
                Some(name) => self.save(&name),
                None => self.ask_name(),
            }
        } else if hit(SAVE_AS) {
            self.ask_name();
        }
    }
    fn motion(&mut self, x: f64, y: f64, fine: bool) {
        let was = std::mem::replace(&mut self.pointer, (x, y));
        let list = matches!(self.mode, Mode::List { .. });
        self.dirty |= list || was.1 < BAR_HEIGHT || y < BAR_HEIGHT;
        if self.below || (y >= BAR_HEIGHT && !list) {
            self.panel.motion(x, y - BAR_HEIGHT, fine);
        } else {
            self.panel.leave();
        }
    }
    fn release(&mut self) {
        if std::mem::take(&mut self.below) {
            self.panel.release();
        }
    }
    fn leave(&mut self) {
        self.pointer = (-1.0, -1.0);
        self.dirty = true;
        self.panel.leave();
    }
    fn wheel(&mut self, x: f64, y: f64, steps: f64, fine: bool) {
        let last = self.names.len().saturating_sub(self.rows());
        if let Mode::List { from, .. } = &mut self.mode {
            *from = (*from as f64 - steps * 2.0).clamp(0.0, last as f64) as usize;
            self.dirty = true;
        } else if y >= BAR_HEIGHT {
            self.panel.wheel(x, y - BAR_HEIGHT, steps, fine);
        }
    }
    fn draw(&mut self, c: &Canvas, everything: bool) -> Option<(f64, f64)> {
        self.follow();
        let everything = everything | std::mem::take(&mut self.uncover);
        c.set_origin(BAR_HEIGHT);
        let below = self.panel.draw(c, everything);
        c.set_origin(0.0);
        let mut span = below.map(|(a, b)| (a + BAR_HEIGHT, b + BAR_HEIGHT));
        let dirty = std::mem::take(&mut self.dirty) || everything;
        if dirty {
            self.draw_bar(c);
            span = Some((0.0, span.map_or(BAR_HEIGHT, |s| s.1)));
        }
        if matches!(self.mode, Mode::List { .. }) && span.is_some() {
            self.draw_list(c);
            let a = self.list_area();
            span = span.map(|(from, to)| (from.min(a.y), to.max(a.y + a.h)));
        }
        span
    }
}
