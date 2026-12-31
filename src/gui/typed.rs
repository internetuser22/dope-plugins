//! Typing a value in place of a control's number.

use super::bar::Key;
use super::canvas::{Align, Canvas};
use super::view::{Rect, ACCENT, CORAL, SCREEN, SLATE, TEXT};
use crate::params::Def;

const LONGEST: usize = 10;

pub(super) struct Typed {
    pub param: usize,
    def: &'static Def,
    text: String,
    /// Still the old value, which the first key replaces
    fresh: bool,
    wrong: bool,
}

pub(super) enum Answer {
    More,
    Cancel,
    Set(f64),
}

impl Typed {
    pub fn new(param: usize, def: &'static Def, host: f64) -> Self {
        Self { param, def, text: def.format(host), fresh: true, wrong: false }
    }
    pub fn key(&mut self, key: Key) -> Answer {
        self.wrong = false;
        match key {
            Key::Escape => return Answer::Cancel,
            Key::Enter if self.fresh => return Answer::Cancel,
            Key::Enter => match self.value() {
                Some(v) => return Answer::Set(v),
                None => self.wrong = true,
            },
            Key::Erase if self.fresh => self.text.clear(),
            Key::Erase => {
                self.text.pop();
            }
            Key::Text(c) => {
                if self.fresh {
                    self.text.clear();
                }
                if self.text.chars().count() < LONGEST {
                    self.text.push(c);
                }
            }
        }
        self.fresh = false;
        Answer::More
    }
    /// What has been typed so far, if it is something and makes sense.
    pub fn value(&self) -> Option<f64> {
        if self.fresh { None } else { self.def.parse(&self.text) }
    }
    pub fn draw(&self, c: &Canvas, a: Rect) {
        c.color(SCREEN);
        c.rounded(a.x + 0.5, a.y + 0.5, a.w - 1.0, a.h - 1.0, 4.0);
        c.fill();
        c.color(if self.wrong { CORAL } else { ACCENT });
        c.rounded(a.x + 0.5, a.y + 0.5, a.w - 1.0, a.h - 1.0, 4.0);
        c.stroke(1.0);
        let (x, y) = (a.x + a.w / 2.0, a.y + a.h / 2.0);
        c.color(if self.fresh { SLATE } else { TEXT });
        let width = c.text(x, y + 5.0, 14.0, false, Align::Center, &self.text);
        c.color(ACCENT);
        c.rect(x + if self.fresh { -width / 2.0 - 3.0 } else { width / 2.0 + 1.5 }, y - 7.0, 1.5, 14.0);
        c.fill();
    }
}
