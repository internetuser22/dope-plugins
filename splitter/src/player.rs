//! Plays the pieces together through PulseAudio (or PipeWire's stand-in for it), loaded at run
//! time so that the window still works on a machine without either.

use crate::wav::Wav;
use std::ffi::{c_char, c_int, c_void, CStr};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

#[repr(C)]
struct SampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}
#[repr(C)]
struct BufferAttr {
    maxlength: u32,
    tlength: u32,
    prebuf: u32,
    minreq: u32,
    fragsize: u32,
}
type New = unsafe extern "C" fn(
    *const c_char, *const c_char, c_int, *const c_char, *const c_char, *const SampleSpec, *const c_void,
    *const BufferAttr, *mut c_int,
) -> *mut c_void;
type Write = unsafe extern "C" fn(*mut c_void, *const c_void, usize, *mut c_int) -> c_int;
type Free = unsafe extern "C" fn(*mut c_void);
type StrError = unsafe extern "C" fn(c_int) -> *const c_char;

struct Output {
    stream: *mut c_void,
    write: Write,
    free: Free,
    _lib: libloading::Library,
}

impl Output {
    fn open(rate: u32) -> Result<Self, String> {
        unsafe {
            let lib = libloading::Library::new("libpulse-simple.so.0").map_err(|_| "PulseAudio is not installed")?;
            let new: New = *lib.get(b"pa_simple_new\0").map_err(|e| e.to_string())?;
            let write: Write = *lib.get(b"pa_simple_write\0").map_err(|e| e.to_string())?;
            let free: Free = *lib.get(b"pa_simple_free\0").map_err(|e| e.to_string())?;
            let spec = SampleSpec { format: 5, rate, channels: 2 }; // float32le
            let target = rate / 20 * 8; // 50 ms, so solo and mute respond at once
            let attr =
                BufferAttr { maxlength: u32::MAX, tlength: target, prebuf: u32::MAX, minreq: u32::MAX, fragsize: u32::MAX };
            let mut error = 0;
            let stream =
                new(null(), c"Dope Split".as_ptr(), 1, null(), c"Drum pieces".as_ptr(), &spec, null(), &attr, &mut error);
            if stream.is_null() {
                let why = libloading::Library::new("libpulse.so.0").ok().and_then(|l| {
                    let f: StrError = *l.get(b"pa_strerror\0").ok()?;
                    Some(CStr::from_ptr(f(error)).to_string_lossy().into_owned())
                });
                return Err(why.unwrap_or_else(|| "no audio output".into()));
            }
            Ok(Self { stream, write, free, _lib: lib })
        }
    }
    fn play(&mut self, block: &[f32]) -> bool {
        unsafe { (self.write)(self.stream, block.as_ptr() as *const c_void, size_of_val(block), null_mut()) == 0 }
    }
}
impl Drop for Output {
    fn drop(&mut self) {
        unsafe { (self.free)(self.stream) }
    }
}

/// Sums the audible pieces, fading each in and out so that switching does not click.
pub struct Mixer {
    pieces: Vec<Wav>,
    gains: Vec<f32>,
    block: Vec<f32>,
    bytes: Vec<u8>,
}

impl Mixer {
    pub fn new(pieces: Vec<Wav>) -> Self {
        Self { gains: vec![0.0; pieces.len()], pieces, block: Vec::new(), bytes: Vec::new() }
    }
    pub fn fill(&mut self, at: usize, audible: u32, out: &mut [f32]) -> std::io::Result<()> {
        out.fill(0.0);
        self.block.resize(out.len(), 0.0);
        let step = 1.0 / (out.len() / 2) as f32;
        for (i, wav) in self.pieces.iter().enumerate() {
            let (from, to) = (self.gains[i], (audible >> i & 1) as f32);
            if from == 0.0 && to == 0.0 {
                continue;
            }
            wav.read(at, &mut self.block, &mut self.bytes)?;
            for (k, (o, s)) in out.chunks_exact_mut(2).zip(self.block.chunks_exact(2)).enumerate() {
                let g = from + (to - from) * (k + 1) as f32 * step;
                o[0] += s[0] * g;
                o[1] += s[1] * g;
            }
            self.gains[i] = to;
        }
        Ok(())
    }
}

#[derive(Default)]
struct Control {
    playing: AtomicBool,
    quit: AtomicBool,
    position: AtomicUsize,
    audible: AtomicU32,
    error: Mutex<Option<String>>,
}

pub struct Player {
    control: Arc<Control>,
    thread: Option<JoinHandle<()>>,
}

impl Player {
    pub fn new(pieces: Vec<Wav>) -> Self {
        let control = Arc::new(Control::default());
        control.audible.store(u32::MAX, Relaxed);
        let shared = control.clone();
        let thread = std::thread::spawn(move || run(pieces, &shared));
        Self { control, thread: Some(thread) }
    }
    pub fn playing(&self) -> bool {
        self.control.playing.load(Relaxed)
    }
    pub fn play(&self, on: bool) {
        if on {
            *self.control.error.lock().unwrap() = None;
        }
        self.control.playing.store(on, Relaxed);
        if let Some(t) = &self.thread {
            t.thread().unpark();
        }
    }
    pub fn position(&self) -> usize {
        self.control.position.load(Relaxed)
    }
    pub fn seek(&self, frame: usize) {
        self.control.position.store(frame, Relaxed);
    }
    pub fn set_audible(&self, mask: u32) {
        self.control.audible.store(mask, Relaxed);
    }
    pub fn error(&self) -> Option<String> {
        self.control.error.lock().unwrap().clone()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.control.quit.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

fn run(pieces: Vec<Wav>, c: &Control) {
    let (rate, frames) = pieces.first().map_or((44100, 0), |w| (w.rate, w.frames));
    let mut mixer = Mixer::new(pieces);
    let mut output: Option<Output> = None;
    let mut block = vec![0f32; rate as usize / 100 * 2];
    let stop = |why: String| {
        *c.error.lock().unwrap() = Some(why);
        c.playing.store(false, Relaxed);
    };
    while !c.quit.load(Relaxed) {
        if !c.playing.load(Relaxed) {
            output = None; // let the sound card sleep
            std::thread::park_timeout(Duration::from_millis(500));
            continue;
        }
        if output.is_none() {
            match Output::open(rate) {
                Ok(o) => output = Some(o),
                Err(e) => {
                    stop(e);
                    continue;
                }
            }
        }
        let at = c.position.load(Relaxed);
        if let Err(e) = mixer.fill(at, c.audible.load(Relaxed), &mut block) {
            stop(e.to_string());
            continue;
        }
        if !output.as_mut().is_some_and(|o| o.play(&block)) {
            output = None;
            stop("The audio output went away".into());
            continue;
        }
        let next = at + block.len() / 2;
        // Fails harmlessly if the user moved the playhead in the meantime.
        if next >= frames {
            let _ = c.position.compare_exchange(at, 0, Relaxed, Relaxed);
            c.playing.store(false, Relaxed);
        } else {
            let _ = c.position.compare_exchange(at, next, Relaxed, Relaxed);
        }
    }
}
