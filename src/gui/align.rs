//! The aligner's panel: a triggered scope of track over reference, and how well they agree.

use super::canvas::{Align, Canvas};
use super::lcd;
use super::view::*;
use crate::align::{self as a, FOUND, NO_MATCH};
use std::collections::VecDeque;
use std::sync::atomic::Ordering::Relaxed;

pub const WIDTH: f64 = 640.0;
pub const HEIGHT: f64 = 474.0;
const DISPLAY: Rect = rect(0.0, 48.0, WIDTH, 290.0);
const PLOT: Rect = rect(24.0, 84.0, 592.0, 166.0);
const BEFORE_HIT: usize = 120;
const SHOWN: usize = 720;

pub(super) fn widgets() -> Vec<Widget> {
    vec![
        widget(a::BYPASS, rect(548.0, 11.0, 80.0, 24.0), Kind::Toggle { label: "Bypass", alert: true }),
        widget(a::LEARN, rect(24.0, 362.0, 172.0, 36.0), Kind::Toggle { label: "Align", alert: false }),
        widget(a::DELAY, rect(218.0, 342.0, 106.0, 120.0), Kind::Knob { label: "Delay", tile: true }),
        widget(a::ROTATE, rect(334.0, 342.0, 106.0, 120.0), Kind::Knob { label: "Rotate above", tile: true }),
        widget(a::POLARITY, rect(460.0, 378.0, 158.0, 24.0), Kind::Segments(&["Normal", "Flipped"])),
        widget(a::HEAR_SUM, rect(462.0, 424.0, 154.0, 24.0), Kind::Toggle { label: "Hear reference", alert: false }),
    ]
}

/// Holds the latest hit still, so the two traces can be compared.
#[derive(Default)]
pub(super) struct Scope {
    recent: VecDeque<[f32; 2]>,
    held: Vec<[f32; 2]>,
    slow: f32,
    /// Samples still to collect for the current hit.
    waiting: Option<usize>,
    rest: usize,
    seen_progress: u32,
    seen_outcome: u32,
}

impl Scope {
    fn add(&mut self, s: [f32; 2]) {
        if self.recent.len() == SHOWN {
            self.recent.pop_front();
        }
        self.recent.push_back(s);
        // Trigger on either trace, whichever comes first.
        let level = s[0].abs().max(s[1].abs());
        self.rest = self.rest.saturating_sub(1);
        match &mut self.waiting {
            Some(0) => {
                self.held = self.recent.iter().copied().collect();
                self.waiting = None;
                self.rest = 3000;
            }
            Some(n) => *n -= 1,
            None if self.rest == 0 && level > 0.01 && level > self.slow * 3.0 => {
                self.waiting = Some(SHOWN - BEFORE_HIT);
            }
            None => {}
        }
        self.slow += (level - self.slow) * 0.002;
    }
}

impl View {
    pub(super) fn draw_align(&mut self, c: &Canvas, everything: bool) -> Option<(f64, f64)> {
        while let Some(s) = self.shared.scope.pop() {
            self.scope.add(s);
        }
        self.check_version(everything);
        let (progress, outcome) = (self.shared.progress.load(Relaxed), self.shared.outcome.load(Relaxed));
        if (progress, outcome) != (self.scope.seen_progress, self.scope.seen_outcome) {
            (self.scope.seen_progress, self.scope.seen_outcome) = (progress, outcome);
            self.dirty = true;
        }
        if self.dirty {
            self.dirty = false;
            self.draw_align_panel(c);
            self.draw_align_display(c);
            return Some((0.0, HEIGHT));
        }
        self.draw_align_display(c);
        Some((DISPLAY.y, DISPLAY.y + DISPLAY.h))
    }

    fn draw_align_panel(&mut self, c: &Canvas) {
        draw_frame(c, WIDTH, HEIGHT, "DOPE", "ALIGN");
        card(c, rect(12.0, 342.0, 196.0, 120.0), "");
        card(c, rect(450.0, 342.0, 178.0, 120.0), "Polarity");
        let learning = self.shared.get(a::LEARN) > 0.5;
        let label = if learning { "Listening\u{2026}" } else { "Align" };
        for w in &mut self.widgets {
            if w.param == a::LEARN {
                w.kind = Kind::Toggle { label, alert: false };
            }
        }
        self.draw_widgets(c);
        let progress = self.shared.progress.load(Relaxed);
        let (first, second) = if learning && progress == 0 {
            ("Play the track with a".to_string(), "reference on the sidechain")
        } else if learning {
            (format!("{progress} % captured"), "Click again to use it now")
        } else {
            match self.shared.outcome.load(Relaxed) {
                FOUND => ("Aligned.".to_string(), "Adjust by hand if needed"),
                NO_MATCH => ("No clear match found.".to_string(), "Check the sidechain source"),
                _ => ("Matches this track to the".to_string(), "sidechain while playing"),
            }
        };
        c.color(LABEL);
        c.text(24.0, 424.0, 12.0, false, Align::Left, &first);
        c.text(24.0, 441.0, 12.0, false, Align::Left, second);
    }

    fn draw_align_display(&self, c: &Canvas) {
        c.color(BACK);
        c.rect(DISPLAY.x, DISPLAY.y, DISPLAY.w, DISPLAY.h);
        c.fill();
        card(c, rect(12.0, 54.0, 616.0, 208.0), "Last hit");
        card(c, rect(12.0, 270.0, 616.0, 64.0), "");
        for (x, color, name) in [(480.0, AMBER, "REFERENCE"), (566.0, ACCENT, "TRACK")] {
            c.color(color);
            c.rounded(x, 68.0, 9.0, 3.0, 1.5);
            c.fill();
            c.color(LABEL);
            c.text(x + 13.0, 73.0, 10.5, false, Align::Left, name);
        }

        let middle = PLOT.y + PLOT.h / 2.0;
        let held = &self.scope.held;
        // Each trace is scaled to its own peak: this compares shape and timing, not level.
        let trace = |i: usize| {
            let peak = held.iter().fold(1e-6f32, |m, s| m.max(s[i].abs())) as f64;
            held.iter().enumerate().map(move |(k, s)| {
                (PLOT.x + k as f64 / SHOWN as f64 * PLOT.w, middle - s[i] as f64 / peak * PLOT.h * 0.42)
            })
        };
        c.clipped(PLOT.x, PLOT.y, PLOT.w, PLOT.h, || {
            c.color(SCREEN);
            c.rect(PLOT.x, PLOT.y, PLOT.w, PLOT.h);
            c.fill();
            c.color(GRID);
            c.line(PLOT.x, middle, PLOT.x + PLOT.w, middle, 1.0);
            for k in 1..6 {
                let x = PLOT.x + (k * BEFORE_HIT) as f64 / SHOWN as f64 * PLOT.w;
                c.line(x, PLOT.y, x, PLOT.y + PLOT.h, 1.0);
            }
            if held.is_empty() {
                c.color(ACCENT);
                c.text(WIDTH / 2.0, middle - 12.0, 14.0, false, Align::Center, "Hits appear here during playback");
            } else {
                let ends = |x: f64| std::iter::once((x, middle));
                c.polyline(ends(PLOT.x).chain(trace(1)).chain(ends(PLOT.x + PLOT.w)));
                c.color_a(AMBER, 0.22);
                c.fill();
                c.polyline(trace(1));
                c.color_a(AMBER, 0.9);
                c.stroke(1.3);
                c.polyline(trace(0));
                c.color(ACCENT);
                c.stroke(1.8);
            }
        });
        self.tubes[0].borrow_mut().apply(c, PLOT.x, PLOT.y, PLOT.w, PLOT.h);

        for (i, name) in ["MATCH BEFORE", "MATCH AFTER"].iter().enumerate() {
            let y = 291.0 + i as f64 * 23.0;
            let bar = rect(122.0, y - 3.5, 400.0, 7.0);
            let v = f32::from_bits(self.shared.correlation[i].load(Relaxed)) as f64;
            c.color(TRACK);
            c.rounded(bar.x, bar.y, bar.w, bar.h, 3.5);
            c.fill();
            let zero = bar.x + bar.w / 2.0;
            let color = if v < 0.0 { CORAL } else if i == 0 { AMBER } else { ACCENT };
            if v.is_finite() {
                let len = v.clamp(-1.0, 1.0) * bar.w / 2.0;
                c.color(color);
                c.rounded(zero.min(zero + len), bar.y, len.abs().max(7.0), bar.h, 3.5);
                c.fill();
            }
            c.color(SLATE);
            c.line(zero, bar.y - 2.0, zero, bar.y + bar.h + 2.0, 1.0);
            c.color(LABEL);
            c.text(24.0, y + 4.0, 11.0, false, Align::Left, name);
            let text = if v.is_finite() { format!("{v:+.2}") } else { "-".into() };
            lcd::text(c, 616.0, y, 2.5, Align::Right, if i == 1 { color } else { TEXT }, 1.0, &text);
        }
    }
}
