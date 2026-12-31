//! State shared between the audio thread, the main thread and the GUI. No locks.

use crate::params::{Def, Values, MAX};
use std::cell::UnsafeCell;
use std::mem::MaybeUninit;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};

/// Single-producer single-consumer queue; `push` drops the item when full.
pub struct Ring<T: Copy, const N: usize> {
    slots: [UnsafeCell<MaybeUninit<T>>; N],
    head: AtomicUsize,
    tail: AtomicUsize,
}

unsafe impl<T: Copy + Send, const N: usize> Sync for Ring<T, N> {}

impl<T: Copy, const N: usize> Ring<T, N> {
    pub fn new() -> Self {
        Self {
            slots: std::array::from_fn(|_| UnsafeCell::new(MaybeUninit::uninit())),
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
        }
    }
    pub fn push(&self, item: T) -> bool {
        let head = self.head.load(Relaxed);
        if head.wrapping_sub(self.tail.load(Acquire)) >= N {
            return false;
        }
        unsafe { (*self.slots[head % N].get()).write(item) };
        self.head.store(head.wrapping_add(1), Release);
        true
    }
    pub fn pop(&self) -> Option<T> {
        let tail = self.tail.load(Relaxed);
        if tail == self.head.load(Acquire) {
            return None;
        }
        let item = unsafe { (*self.slots[tail % N].get()).assume_init() };
        self.tail.store(tail.wrapping_add(1), Release);
        Some(item)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Edit {
    Begin(u32),
    Value(u32, f64),
    End(u32),
}

/// One display column (about 5 ms of audio), all in dB.
#[derive(Clone, Copy, Debug)]
pub struct Column {
    pub input: f32,
    pub output: f32,
    pub key: f32,
    pub gain: f32,
}

pub const COLUMNS_PER_SECOND: f64 = 200.0;

pub struct Shared {
    pub defs: &'static [Def],
    values: [AtomicU64; MAX],
    version: AtomicU32,
    /// GUI edits the host still has to be told about.
    pub edits: Ring<Edit, 1024>,
    pub columns: Ring<Column, 1024>,
    pub restart_requested: AtomicBool,
    pub sample_rate: AtomicU32,
    /// The whole plugin's, in samples
    pub latency: AtomicU32,
    /// The preset the settings came from, empty if not known. Never touched by the audio thread.
    pub preset: Mutex<String>,
    /// The host still has to be told that all settings may have changed.
    pub preset_loaded: AtomicBool,
    /// Chain only: the module whose panel is showing, and each module's largest gain change (f32 bits).
    pub focus: AtomicU32,
    pub activity: [AtomicU32; crate::rack::SLOTS],
    /// Equaliser: how far each band has moved. Smooth: its reduction curve. Limiter and Clip: what the ceiling catches. f32 bits, dB.
    pub curve: [AtomicU32; 128],
    /// Clip: true peak now, left and right, and the highest since the reset, in dB (f32 bits).
    pub peaks: [AtomicU32; 4],
    pub reset_peaks: AtomicBool,
    /// Aligner: [track, reference] at half rate. Equaliser and Smooth: [input, output].
    pub scope: Ring<[f32; 2], 16384>,
    // Aligner only: what the panel reports.
    /// f32 bits, before and after alignment; NaN without a signal on both sides.
    pub correlation: [AtomicU32; 2],
    pub progress: AtomicU32,
    pub outcome: AtomicU32,
}

impl Shared {
    pub fn new(defs: &'static [Def]) -> Self {
        Self {
            defs,
            values: crate::params::defaults(defs).map(|v| AtomicU64::new(v.to_bits())),
            version: AtomicU32::new(1),
            edits: Ring::new(),
            columns: Ring::new(),
            restart_requested: AtomicBool::new(false),
            sample_rate: AtomicU32::new(48000),
            latency: AtomicU32::new(0),
            preset: Mutex::default(),
            preset_loaded: AtomicBool::new(false),
            focus: AtomicU32::new(1),
            activity: Default::default(),
            curve: std::array::from_fn(|_| AtomicU32::new(0)),
            peaks: std::array::from_fn(|_| AtomicU32::new((-120f32).to_bits())),
            reset_peaks: AtomicBool::new(false),
            scope: Ring::new(),
            correlation: std::array::from_fn(|_| AtomicU32::new(f32::NAN.to_bits())),
            progress: AtomicU32::new(0),
            outcome: AtomicU32::new(0),
        }
    }
    pub fn get(&self, i: usize) -> f64 {
        f64::from_bits(self.values[i].load(Relaxed))
    }
    pub fn plain(&self, i: usize) -> f64 {
        self.defs[i].to_plain(self.get(i))
    }
    pub fn set(&self, i: usize, host: f64) {
        self.values[i].store(self.defs[i].sanitize(host).to_bits(), Relaxed);
        self.version.fetch_add(1, Release);
    }
    pub fn version(&self) -> u32 {
        self.version.load(Acquire)
    }
    pub fn all(&self) -> Values {
        std::array::from_fn(|i| self.get(i))
    }
}
