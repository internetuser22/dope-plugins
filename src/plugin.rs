//! CLAP glue: factory, lifecycle, processing and extensions.

use crate::align::{self, Aligner, Capture};
use crate::gui::Gui;
use crate::params::{self as p, defaults, Def, Values, MAX};
use crate::rack::{self, Module, Rack};
use crate::shared::{Edit, Shared};
use crate::{clip, comp, eq, limiter, pop, smooth, tape};
use clap_sys::ext::{
    audio_ports::*, gui::*, latency::*, params::*, remote_controls::*, state::*, timer_support::*,
};
use clap_sys::factory::plugin_factory::*;
use clap_sys::{audio_buffer::*, events::*, host::*, id::*, plugin::*, plugin_features::*, process::*, stream::*};
use std::cell::UnsafeCell;
use std::ffi::{c_char, c_void, CStr};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering::*};
use std::sync::Arc;

#[repr(transparent)]
struct Features([*const c_char; 6]);
unsafe impl Sync for Features {}
const fn features(first: &'static CStr, second: &'static CStr) -> Features {
    Features([
        CLAP_PLUGIN_FEATURE_AUDIO_EFFECT.as_ptr(),
        first.as_ptr(),
        second.as_ptr(),
        CLAP_PLUGIN_FEATURE_MIXING.as_ptr(),
        CLAP_PLUGIN_FEATURE_STEREO.as_ptr(),
        null(),
    ])
}
static GATE_FEATURES: Features = features(CLAP_PLUGIN_FEATURE_GATE, CLAP_PLUGIN_FEATURE_EXPANDER);
static ALIGN_FEATURES: Features = features(CLAP_PLUGIN_FEATURE_UTILITY, c"phase-alignment");
static COMP_FEATURES: Features = features(CLAP_PLUGIN_FEATURE_COMPRESSOR, c"dynamics");
static EQ_FEATURES: Features = features(CLAP_PLUGIN_FEATURE_EQUALIZER, CLAP_PLUGIN_FEATURE_FILTER);
static SMOOTH_FEATURES: Features = features(CLAP_PLUGIN_FEATURE_DEESSER, c"dynamics");
static LIMITER_FEATURES: Features = features(CLAP_PLUGIN_FEATURE_LIMITER, CLAP_PLUGIN_FEATURE_DISTORTION);
static CLIP_FEATURES: Features = features(CLAP_PLUGIN_FEATURE_LIMITER, CLAP_PLUGIN_FEATURE_DISTORTION);
static TAPE_FEATURES: Features = features(CLAP_PLUGIN_FEATURE_DISTORTION, c"tape");
static CHAIN_FEATURES: Features = features(CLAP_PLUGIN_FEATURE_MULTI_EFFECTS, CLAP_PLUGIN_FEATURE_COMPRESSOR);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Gate,
    Align,
    Comp,
    Eq,
    Smooth,
    Chain,
    Limiter,
    Tape,
    Clip,
    Pop,
}
/// In the order of `DESCRIPTORS`.
pub const KINDS: [Kind; 10] = [
    Kind::Gate, Kind::Align, Kind::Comp, Kind::Eq, Kind::Smooth, Kind::Chain, Kind::Limiter, Kind::Tape,
    Kind::Clip, Kind::Pop,
];

impl Kind {
    /// What the plugin runs, unless it is the aligner or the chain.
    pub fn module(self) -> Option<Module> {
        match self {
            Kind::Gate => Some(Module::Gate),
            Kind::Comp => Some(Module::Comp),
            Kind::Eq => Some(Module::Eq),
            Kind::Smooth => Some(Module::Smooth),
            Kind::Limiter => Some(Module::Limiter),
            Kind::Tape => Some(Module::Tape),
            Kind::Clip => Some(Module::Clip),
            Kind::Pop => Some(Module::Pop),
            Kind::Align | Kind::Chain => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Kind::Gate => "Dope Gate",
            Kind::Align => "Dope Align",
            Kind::Comp => "Dope Comp",
            Kind::Eq => "Dope EQ",
            Kind::Smooth => "Dope Smooth",
            Kind::Chain => "Dope Chain",
            Kind::Limiter => "Dope Limiter",
            Kind::Tape => "Dope Tape",
            Kind::Clip => "Dope Clip",
            Kind::Pop => "Dope Pop",
        }
    }
    pub fn defs(self) -> &'static [Def] {
        match self.module() {
            Some(m) => m.all_defs(),
            None if self == Kind::Align => &align::DEFS,
            None => rack::chain_defs(),
        }
    }
}

const fn descriptor(
    id: &'static CStr, name: &'static CStr, description: &'static CStr, features: &'static Features,
) -> clap_plugin_descriptor {
    clap_plugin_descriptor {
        clap_version: clap_sys::version::CLAP_VERSION,
        id: id.as_ptr(),
        name: name.as_ptr(),
        vendor: c"Dope".as_ptr(),
        url: c"".as_ptr(),
        manual_url: c"".as_ptr(),
        support_url: c"".as_ptr(),
        version: c"0.7.0".as_ptr(),
        description: description.as_ptr(),
        features: features.0.as_ptr(),
    }
}

static DESCRIPTORS: [clap_plugin_descriptor; 10] = [
    descriptor(
        c"dope.gate",
        c"Dope Gate",
        c"Gate, expander and ducker with lookahead and sidechain filtering",
        &GATE_FEATURES,
    ),
    descriptor(
        c"dope.align",
        c"Dope Align",
        c"Aligns a track's delay, polarity and phase with a reference on the sidechain",
        &ALIGN_FEATURES,
    ),
    descriptor(
        c"dope.comp",
        c"Dope Comp",
        c"Compressor with five characters, lookahead and sidechain filtering",
        &COMP_FEATURES,
    ),
    descriptor(c"dope.eq", c"Dope EQ", c"Eight-band equaliser with dynamic bands and mid/side", &EQ_FEATURES),
    descriptor(c"dope.smooth", c"Dope Smooth", c"Spectral de-esser and harshness remover", &SMOOTH_FEATURES),
    descriptor(
        c"dope.chain",
        c"Dope Chain",
        c"Gate, de-plosive, Smooth, equaliser, compressor, tape, limiter and clipper in any order",
        &CHAIN_FEATURES,
    ),
    descriptor(
        c"dope.limiter",
        c"Dope Limiter",
        c"Limiter with a clean and a diode-bridge mode, and a true-peak ceiling",
        &LIMITER_FEATURES,
    ),
    descriptor(
        c"dope.tape",
        c"Dope Tape",
        c"Tape saturation with three speeds, head bump, wow and hiss",
        &TAPE_FEATURES,
    ),
    descriptor(
        c"dope.clip",
        c"Dope Clip",
        c"Clipper with an adjustable knee, true-peak ceiling and meter",
        &CLIP_FEATURES,
    ),
    descriptor(c"dope.pop", c"Dope Pop", c"De-plosive for voices", &SMOOTH_FEATURES),
];

pub unsafe extern "C" fn entry_init(_path: *const c_char) -> bool {
    true
}
pub unsafe extern "C" fn entry_deinit() {}
pub unsafe extern "C" fn entry_get_factory(id: *const c_char) -> *const c_void {
    if !id.is_null() && CStr::from_ptr(id) == CLAP_PLUGIN_FACTORY_ID {
        &FACTORY as *const _ as *const c_void
    } else {
        null()
    }
}

static FACTORY: clap_plugin_factory = clap_plugin_factory {
    get_plugin_count: Some(factory_count),
    get_plugin_descriptor: Some(factory_descriptor),
    create_plugin: Some(factory_create),
};
unsafe extern "C" fn factory_count(_: *const clap_plugin_factory) -> u32 {
    DESCRIPTORS.len() as u32
}
unsafe extern "C" fn factory_descriptor(_: *const clap_plugin_factory, i: u32) -> *const clap_plugin_descriptor {
    DESCRIPTORS.get(i as usize).map_or(null(), |d| d)
}
unsafe extern "C" fn factory_create(
    _: *const clap_plugin_factory, host: *const clap_host, id: *const c_char,
) -> *const clap_plugin {
    if host.is_null() || id.is_null() {
        return null();
    }
    let id = CStr::from_ptr(id);
    let Some(index) = DESCRIPTORS.iter().position(|d| CStr::from_ptr(d.id) == id) else { return null() };
    let kind = KINDS[index];
    let defs = kind.defs();
    let boxed = Box::new(Plugin {
        clap: clap_plugin {
            desc: &DESCRIPTORS[index],
            plugin_data: null_mut(),
            init: Some(init),
            destroy: Some(destroy),
            activate: Some(activate),
            deactivate: Some(deactivate),
            start_processing: Some(start_processing),
            stop_processing: Some(stop_processing),
            reset: Some(reset),
            process: Some(process),
            get_extension: Some(get_extension),
            on_main_thread: Some(on_main_thread),
        },
        host,
        kind,
        shared: Arc::new(Shared::new(defs)),
        latency: AtomicU32::new(0),
        audio: UnsafeCell::new(Audio {
            defs,
            engine: None,
            base: defaults(defs),
            modulation: [0.0; MAX],
            seen_version: 0,
        }),
        main: UnsafeCell::new(Main { gui: None, timer: None, scale: 1.0, capture: None }),
    });
    let raw = Box::into_raw(boxed);
    (*raw).clap.plugin_data = raw as *mut c_void;
    &(*raw).clap
}

/// Owned by the audio thread while active, by the main thread otherwise.
struct Audio {
    defs: &'static [Def],
    engine: Option<Dsp>,
    base: Values,
    modulation: Values,
    seen_version: u32,
}

#[allow(clippy::large_enum_variant)] // one per plugin instance
enum Dsp {
    /// With the structural settings it was built for.
    Rack(Rack, u64),
    Align(Aligner),
}

/// All settings that need a restart, packed into one number.
fn structure(defs: &'static [Def], v: &Values) -> u64 {
    let shares = rack::shares_delay(defs, v) as u64;
    shares | 2 * defs.iter().zip(v).filter(|(d, _)| d.structural).fold(1, |all, (_, v)| all << 3 | *v as u64 & 7)
}

impl Dsp {
    fn set_params(&mut self, v: &Values) {
        match self {
            Dsp::Rack(r, _) => r.set_params(v),
            Dsp::Align(a) => a.set_params(v),
        }
    }
    fn reset(&mut self) {
        match self {
            Dsp::Rack(r, _) => r.reset(),
            Dsp::Align(a) => a.reset(),
        }
    }
    fn tick(&mut self, input: [f32; 2], key: [f32; 2], shared: &Shared) -> [f32; 2] {
        match self {
            Dsp::Rack(r, _) => r.tick(input, key, shared),
            Dsp::Align(a) => a.tick(input, key),
        }
    }
}

impl Audio {
    fn effective(&self) -> Values {
        std::array::from_fn(|i| self.defs.get(i).map_or(0.0, |d| d.sanitize(self.base[i] + self.modulation[i])))
    }
    fn apply(&mut self) {
        let v = self.effective();
        if let Some(e) = &mut self.engine {
            e.set_params(&v);
        }
    }
}

struct Main {
    gui: Option<Gui>,
    timer: Option<clap_id>,
    scale: f64,
    /// The active aligner's capture buffer.
    capture: Option<Arc<Capture>>,
}

struct Plugin {
    clap: clap_plugin,
    host: *const clap_host,
    kind: Kind,
    shared: Arc<Shared>,
    latency: AtomicU32,
    audio: UnsafeCell<Audio>,
    main: UnsafeCell<Main>,
}

unsafe fn this<'a>(plugin: *const clap_plugin) -> &'a Plugin {
    &*((*plugin).plugin_data as *const Plugin)
}
// SAFETY for both: CLAP's threading rules guarantee exclusive access per thread role.
#[allow(clippy::mut_from_ref)]
unsafe fn audio(p: &Plugin) -> &mut Audio {
    &mut *p.audio.get()
}
#[allow(clippy::mut_from_ref)]
unsafe fn main(p: &Plugin) -> &mut Main {
    &mut *p.main.get()
}

unsafe fn host_ext<T>(host: *const clap_host, id: &CStr) -> Option<&'static T> {
    let get = (*host).get_extension?;
    (get(host, id.as_ptr()) as *const T).as_ref()
}

unsafe extern "C" fn init(_: *const clap_plugin) -> bool {
    true
}
unsafe extern "C" fn destroy(plugin: *const clap_plugin) {
    gui_destroy(plugin);
    drop(Box::from_raw((*plugin).plugin_data as *mut Plugin));
}
unsafe extern "C" fn activate(plugin: *const clap_plugin, sr: f64, _min: u32, _max: u32) -> bool {
    if !(sr > 0.0) {
        return false;
    }
    let p = this(plugin);
    let a = audio(p);
    a.seen_version = p.shared.version();
    a.base = p.shared.all();
    let values = a.effective();
    let latency = match p.kind {
        Kind::Align => {
            let aligner = Aligner::new(sr, p.shared.clone(), &values);
            main(p).capture = Some(aligner.capture.clone());
            a.engine = Some(Dsp::Align(aligner));
            align::latency(sr) as u32
        }
        kind => {
            let rack = match kind.module() {
                Some(m) => Rack::single(m, sr, &values),
                None => Rack::chain(sr, &values),
            };
            let latency = rack.latency() as u32;
            a.engine = Some(Dsp::Rack(rack, structure(a.defs, &a.base)));
            latency
        }
    };
    p.shared.sample_rate.store(sr as u32, Relaxed);
    p.shared.latency.store(latency, Relaxed);
    p.shared.restart_requested.store(false, Relaxed);
    if p.latency.swap(latency, Relaxed) != latency {
        if let Some(changed) = host_ext::<clap_host_latency>(p.host, CLAP_EXT_LATENCY).and_then(|l| l.changed) {
            changed(p.host);
        }
    }
    true
}
unsafe extern "C" fn deactivate(plugin: *const clap_plugin) {
    let p = this(plugin);
    finish_learning(p);
    audio(p).engine = None;
    main(p).capture = None;
}
unsafe extern "C" fn start_processing(_: *const clap_plugin) -> bool {
    true
}
unsafe extern "C" fn stop_processing(_: *const clap_plugin) {}
unsafe extern "C" fn reset(plugin: *const clap_plugin) {
    if let Some(e) = &mut audio(this(plugin)).engine {
        e.reset();
    }
}
unsafe extern "C" fn on_main_thread(plugin: *const clap_plugin) {
    finish_learning(this(plugin));
}
/// Main thread: turn a completed capture into settings.
unsafe fn finish_learning(p: &Plugin) {
    if main(p).capture.as_ref().is_some_and(|c| c.finish(&p.shared)) {
        if let Some(flush) = host_ext::<clap_host_params>(p.host, CLAP_EXT_PARAMS).and_then(|h| h.request_flush) {
            flush(p.host);
        }
    }
}

/// Returns true if the event changed a parameter.
unsafe fn handle_event(p: &Plugin, a: &mut Audio, ev: *const clap_event_header) -> bool {
    if ev.is_null() || (*ev).space_id != CLAP_CORE_EVENT_SPACE_ID {
        return false;
    }
    match (*ev).type_ {
        CLAP_EVENT_PARAM_VALUE => {
            let e = &*(ev as *const clap_event_param_value);
            let i = e.param_id as usize;
            if i < a.defs.len() {
                a.base[i] = a.defs[i].sanitize(e.value);
                p.shared.set(i, e.value);
                return true;
            }
        }
        CLAP_EVENT_PARAM_MOD => {
            let e = &*(ev as *const clap_event_param_mod);
            let i = e.param_id as usize;
            if i < a.defs.len() && e.amount.is_finite() {
                a.modulation[i] = e.amount;
                return true;
            }
        }
        _ => {}
    }
    false
}

/// Pick up changes made on other threads, and tell the host about GUI edits.
unsafe fn sync(p: &Plugin, a: &mut Audio, out: *const clap_output_events) {
    let version = p.shared.version();
    if version != a.seen_version {
        a.seen_version = version;
        a.base = p.shared.all();
        a.apply();
    }
    let push = out.as_ref().and_then(|o| o.try_push);
    while let Some(edit) = p.shared.edits.pop() {
        let Some(push) = push else { continue };
        let header = |type_, size: usize| clap_event_header {
            size: size as u32,
            time: 0,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_,
            flags: 0,
        };
        match edit {
            Edit::Value(id, value) => {
                let e = clap_event_param_value {
                    header: header(CLAP_EVENT_PARAM_VALUE, size_of::<clap_event_param_value>()),
                    param_id: id,
                    cookie: null_mut(),
                    note_id: -1,
                    port_index: -1,
                    channel: -1,
                    key: -1,
                    value,
                };
                push(out, &e.header);
            }
            Edit::Begin(id) | Edit::End(id) => {
                let kind = if matches!(edit, Edit::Begin(_)) {
                    CLAP_EVENT_PARAM_GESTURE_BEGIN
                } else {
                    CLAP_EVENT_PARAM_GESTURE_END
                };
                let e = clap_event_param_gesture {
                    header: header(kind, size_of::<clap_event_param_gesture>()),
                    param_id: id,
                };
                push(out, &e.header);
            }
        }
    }
}

unsafe fn request_restart_if_needed(p: &Plugin, a: &Audio) {
    let Some(Dsp::Rack(_, built_for)) = &a.engine else { return };
    if structure(a.defs, &a.base) == *built_for {
        p.shared.restart_requested.store(false, Relaxed);
    } else if !p.shared.restart_requested.swap(true, Relaxed) {
        if let Some(restart) = (*p.host).request_restart {
            restart(p.host);
        }
    }
}

/// Channel pointers of a port, with mono feeding both sides.
unsafe fn channels(buffers: *const clap_audio_buffer, count: u32, index: u32) -> [*mut f32; 2] {
    if buffers.is_null() || index >= count {
        return [null_mut(); 2];
    }
    let b = &*buffers.add(index as usize);
    if b.data32.is_null() || b.channel_count == 0 {
        return [null_mut(); 2];
    }
    [*b.data32, *b.data32.add(if b.channel_count > 1 { 1 } else { 0 })]
}

unsafe extern "C" fn process(plugin: *const clap_plugin, proc: *const clap_process) -> clap_process_status {
    let p = this(plugin);
    let a = audio(p);
    let proc = &*proc;
    sync(p, a, proc.out_events);

    let input = channels(proc.audio_inputs, proc.audio_inputs_count, 0);
    let key = channels(proc.audio_inputs, proc.audio_inputs_count, 1);
    let output = channels(proc.audio_outputs, proc.audio_outputs_count, 0);
    if proc.audio_outputs_count > 0 && !proc.audio_outputs.is_null() {
        (*proc.audio_outputs).constant_mask = 0;
    }
    let read = |c: [*mut f32; 2], i: usize| c.map(|p| if p.is_null() { 0.0 } else { *p.add(i) });

    let events = proc.in_events.as_ref();
    let event_count = events.and_then(|e| Some(e.size?(e))).unwrap_or(0);
    let mut next_event = 0;
    let frames = proc.frames_count;
    let mut at = 0;
    loop {
        // Apply everything due now, then run up to the next event.
        let mut end = frames;
        let mut changed = false;
        while next_event < event_count {
            let Some(e) = events.and_then(|e| e.get?(e, next_event).as_ref()) else {
                next_event += 1;
                continue;
            };
            if e.time > at && at < frames {
                end = e.time.min(frames);
                break;
            }
            changed |= handle_event(p, a, e);
            next_event += 1;
        }
        if changed {
            a.apply();
        }
        if at >= frames {
            break;
        }
        let Some(engine) = &mut a.engine else { return CLAP_PROCESS_ERROR };
        for i in at as usize..end as usize {
            // Read both channels before writing: host buffers may be processed in place.
            let y = engine.tick(read(input, i), read(key, i), &p.shared);
            for c in 0..2 {
                if !output[c].is_null() {
                    *output[c].add(i) = y[c];
                }
            }
        }
        at = end;
    }
    request_restart_if_needed(p, a);
    if let Some(Dsp::Align(al)) = &a.engine {
        if al.capture.ready() {
            if let Some(callback) = (*p.host).request_callback {
                callback(p.host);
            }
        }
    }
    CLAP_PROCESS_CONTINUE
}

// ---------------------------------------------------------------- extensions

unsafe extern "C" fn get_extension(_: *const clap_plugin, id: *const c_char) -> *const c_void {
    if id.is_null() {
        return null();
    }
    let id = CStr::from_ptr(id);
    fn ptr<T>(t: &'static T) -> *const c_void {
        t as *const T as *const c_void
    }
    if id == CLAP_EXT_AUDIO_PORTS {
        ptr(&AUDIO_PORTS)
    } else if id == CLAP_EXT_PARAMS {
        ptr(&PARAMS)
    } else if id == CLAP_EXT_STATE {
        ptr(&STATE)
    } else if id == CLAP_EXT_LATENCY {
        ptr(&LATENCY)
    } else if id == CLAP_EXT_GUI {
        ptr(&GUI)
    } else if id == CLAP_EXT_TIMER_SUPPORT {
        ptr(&TIMER)
    } else if id == CLAP_EXT_REMOTE_CONTROLS || id == CLAP_EXT_REMOTE_CONTROLS_COMPAT {
        ptr(&REMOTE)
    } else {
        null()
    }
}

/// Copy into a fixed C string field, truncating on a character boundary.
unsafe fn copy_str(dst: *mut c_char, capacity: usize, s: &str) {
    if capacity == 0 {
        return;
    }
    let mut n = s.len().min(capacity - 1);
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    std::ptr::copy_nonoverlapping(s.as_ptr() as *const c_char, dst, n);
    *dst.add(n) = 0;
}

static AUDIO_PORTS: clap_plugin_audio_ports =
    clap_plugin_audio_ports { count: Some(ports_count), get: Some(ports_get) };
unsafe extern "C" fn ports_count(_: *const clap_plugin, is_input: bool) -> u32 {
    if is_input { 2 } else { 1 }
}
unsafe extern "C" fn ports_get(
    plugin: *const clap_plugin, index: u32, is_input: bool, info: *mut clap_audio_port_info,
) -> bool {
    if index >= ports_count(plugin, is_input) {
        return false;
    }
    let info = &mut *info;
    let main = index == 0;
    info.id = index;
    copy_str(info.name.as_mut_ptr(), info.name.len(), if main { "Main" } else { "Sidechain" });
    info.flags = if main { CLAP_AUDIO_PORT_IS_MAIN } else { 0 };
    info.channel_count = 2;
    info.port_type = CLAP_PORT_STEREO.as_ptr();
    info.in_place_pair = if main { 0 } else { CLAP_INVALID_ID };
    true
}

static LATENCY: clap_plugin_latency = clap_plugin_latency { get: Some(latency_get) };
unsafe extern "C" fn latency_get(plugin: *const clap_plugin) -> u32 {
    this(plugin).latency.load(Relaxed)
}

static PARAMS: clap_plugin_params = clap_plugin_params {
    count: Some(params_count),
    get_info: Some(params_info),
    get_value: Some(params_value),
    value_to_text: Some(params_to_text),
    text_to_value: Some(params_from_text),
    flush: Some(params_flush),
};
fn bypass_index(kind: Kind) -> usize {
    match kind {
        Kind::Align => align::BYPASS,
        Kind::Chain => rack::CHAIN_BYPASS,
        _ => kind.module().map_or(0, Module::bypass),
    }
}
unsafe extern "C" fn params_count(plugin: *const clap_plugin) -> u32 {
    this(plugin).shared.defs.len() as u32
}
unsafe extern "C" fn params_info(plugin: *const clap_plugin, index: u32, info: *mut clap_param_info) -> bool {
    let p = this(plugin);
    let Some(def) = p.shared.defs.get(index as usize) else { return false };
    let info = &mut *info;
    info.id = index;
    info.flags = if def.structural || (p.kind == Kind::Align && index as usize == align::LEARN) { 0 } else { CLAP_PARAM_IS_AUTOMATABLE };
    if def.is_choice() {
        info.flags |= CLAP_PARAM_IS_STEPPED;
        // Hosts may make a menu of an enum, and there are tens of thousands of chain orders.
        if def.max < 1000.0 {
            info.flags |= CLAP_PARAM_IS_ENUM;
        }
    } else {
        info.flags |= CLAP_PARAM_IS_MODULATABLE;
    }
    if index as usize == bypass_index(p.kind) {
        info.flags |= CLAP_PARAM_IS_BYPASS;
    }
    info.cookie = null_mut();
    copy_str(info.name.as_mut_ptr(), info.name.len(), def.name);
    copy_str(info.module.as_mut_ptr(), info.module.len(), def.module);
    info.min_value = 0.0;
    info.max_value = def.host_max();
    info.default_value = def.host_default();
    true
}
unsafe extern "C" fn params_value(plugin: *const clap_plugin, id: clap_id, out: *mut f64) -> bool {
    if id as usize >= this(plugin).shared.defs.len() {
        return false;
    }
    *out = this(plugin).shared.get(id as usize);
    true
}
unsafe extern "C" fn params_to_text(
    plugin: *const clap_plugin, id: clap_id, value: f64, out: *mut c_char, capacity: u32,
) -> bool {
    let Some(def) = this(plugin).shared.defs.get(id as usize) else { return false };
    copy_str(out, capacity as usize, &def.format(value));
    true
}
unsafe extern "C" fn params_from_text(
    plugin: *const clap_plugin, id: clap_id, text: *const c_char, out: *mut f64,
) -> bool {
    let Some(def) = this(plugin).shared.defs.get(id as usize) else { return false };
    let Some(v) = CStr::from_ptr(text).to_str().ok().and_then(|t| def.parse(t)) else { return false };
    *out = v;
    true
}
unsafe extern "C" fn params_flush(
    plugin: *const clap_plugin, input: *const clap_input_events, out: *const clap_output_events,
) {
    let p = this(plugin);
    let a = audio(p);
    sync(p, a, out);
    if let Some(events) = input.as_ref() {
        if let (Some(size), Some(get)) = (events.size, events.get) {
            for i in 0..size(events) {
                handle_event(p, a, get(events, i));
            }
            a.apply();
        }
    }
    request_restart_if_needed(p, a);
}

const STATE_MAGIC: &[u8; 4] = b"DOPE";
static STATE: clap_plugin_state = clap_plugin_state { save: Some(state_save), load: Some(state_load) };

/// Format: magic, u32 count, then (u32 id, f64 host value) pairs, little endian.
unsafe extern "C" fn state_save(plugin: *const clap_plugin, stream: *const clap_ostream) -> bool {
    let shared = &this(plugin).shared;
    let mut data = STATE_MAGIC.to_vec();
    data.extend((shared.defs.len() as u32).to_le_bytes());
    for i in 0..shared.defs.len() {
        data.extend((i as u32).to_le_bytes());
        data.extend(shared.get(i).to_le_bytes());
    }
    let Some(write) = (*stream).write else { return false };
    let mut sent = 0;
    while sent < data.len() {
        let n = write(stream, data[sent..].as_ptr() as *const c_void, (data.len() - sent) as u64);
        if n <= 0 {
            return false;
        }
        sent += n as usize;
    }
    true
}
unsafe extern "C" fn state_load(plugin: *const clap_plugin, stream: *const clap_istream) -> bool {
    let p = this(plugin);
    let Some(read) = (*stream).read else { return false };
    let mut data = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let n = read(stream, chunk.as_mut_ptr() as *mut c_void, chunk.len() as u64);
        if n < 0 || data.len() > 1 << 20 {
            return false;
        }
        if n == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..n as usize]);
    }
    let Some(mut values) = parse_state(&data, p.shared.defs) else { return false };
    if p.kind == Kind::Align {
        values[align::LEARN] = 0.0; // a saved project should not start listening on its own
    }
    for (i, v) in values.into_iter().enumerate().take(p.shared.defs.len()) {
        p.shared.set(i, v);
    }
    if let Ok(mut name) = p.shared.preset.lock() {
        name.clear();
    }
    // While active, the audio thread notices a latency change on its next block.
    if let Some(rescan) = host_ext::<clap_host_params>(p.host, CLAP_EXT_PARAMS).and_then(|h| h.rescan) {
        rescan(p.host, CLAP_PARAM_RESCAN_VALUES);
    }
    true
}
/// Unknown ids are skipped and missing ones take their default, so versions can mix.
fn parse_state(data: &[u8], defs: &[Def]) -> Option<Values> {
    let body = data.strip_prefix(STATE_MAGIC)?;
    let count = u32::from_le_bytes(body.get(..4)?.try_into().ok()?) as usize;
    let body = &body[4..];
    if body.len() != count.checked_mul(12)? {
        return None;
    }
    let mut values = defaults(defs);
    for pair in body.chunks_exact(12) {
        let id = u32::from_le_bytes(pair[..4].try_into().ok()?) as usize;
        if id < defs.len() {
            values[id] = defs[id].sanitize(f64::from_le_bytes(pair[4..].try_into().ok()?));
        }
    }
    Some(values)
}

static REMOTE: clap_plugin_remote_controls =
    clap_plugin_remote_controls { count: Some(remote_count), get: Some(remote_get) };
const PAGES: [(&str, [usize; 8]); 3] = [
    ("Gate", [p::THRESHOLD, p::RATIO, p::RANGE, p::KNEE, p::ATTACK, p::HOLD, p::RELEASE, p::STYLE]),
    (
        "Key",
        [p::KEY_SOURCE, p::KEY_GAIN, p::KEY_HP, p::KEY_LP, p::KEY_LISTEN, p::LINK, p::CHANNELS, p::HYSTERESIS],
    ),
    (
        "Output",
        [p::INPUT, p::OUTPUT, p::MIX, p::LOOKAHEAD, p::LOOKAHEAD_ON, p::OVERSAMPLING, p::BYPASS, usize::MAX],
    ),
];
const ALIGN_PAGES: [(&str, [usize; 8]); 1] = [(
    "Align",
    [
        align::DELAY, align::POLARITY, align::ROTATE, align::LEARN, align::HEAR_SUM, align::BYPASS, usize::MAX,
        usize::MAX,
    ],
)];
const NO: usize = usize::MAX;
const COMP_PAGES: [(&str, [usize; 8]); 2] = [
    (
        "Comp",
        [
            comp::THRESHOLD, comp::RATIO, comp::KNEE, comp::RANGE, comp::ATTACK, comp::RELEASE, comp::OUTPUT,
            comp::MIX,
        ],
    ),
    (
        "Comp Key",
        [
            comp::STYLE, comp::AUTO_RELEASE, comp::KEY_SOURCE, comp::KEY_HP, comp::KEY_LP, comp::LINK,
            comp::AUTO_GAIN, comp::BYPASS,
        ],
    ),
];
const LIMITER_PAGES: [(&str, [usize; 8]); 2] = [
    (
        "Limiter",
        [
            limiter::THRESHOLD, limiter::DRIVE, limiter::ATTACK, limiter::RECOVERY, limiter::COLOUR, limiter::MIX,
            limiter::MAKEUP, limiter::CEILING,
        ],
    ),
    (
        "Limiter Key",
        [
            limiter::AUTO_RECOVERY, limiter::AUTO_GAIN, limiter::KEY_SOURCE, limiter::KEY_HP, limiter::KEY_LP,
            limiter::LINK, limiter::CEILING_ON, limiter::BYPASS,
        ],
    ),
];
const TAPE_PAGES: [(&str, [usize; 8]); 2] = [
    ("Tape", [tape::DRIVE, tape::BIAS, tape::BUMP, tape::WEAR, tape::WOW, tape::HISS, tape::MIX, tape::OUTPUT]),
    ("Tape Setup", [tape::MODE, tape::SPEED, tape::MATCH, tape::BYPASS, NO, NO, NO, NO]),
];
const CLIP_PAGES: [(&str, [usize; 8]); 1] =
    [("Clip", [clip::DRIVE, clip::CEILING, clip::KNEE, clip::MIX, clip::TRUE_PEAK, clip::BYPASS, NO, NO])];
const POP_PAGES: [(&str, [usize; 8]); 1] = [(
    "Pop",
    [
        pop::SENSITIVITY, pop::FREQUENCY, pop::MAX_CUT, pop::RELEASE, pop::MIX, pop::OUTPUT, pop::REALTIME, pop::BYPASS,
    ],
)];
const SMOOTH_PAGES: [(&str, [usize; 8]); 2] = [
    (
        "Smooth",
        [
            smooth::ESS, smooth::ESS_SENSE, smooth::HARSH, smooth::HARSH_SHARP, smooth::SPEED, smooth::MAX_CUT,
            smooth::MIX, smooth::DELTA,
        ],
    ),
    (
        "Smooth Ranges",
        [
            smooth::ESS_LOW, smooth::ESS_HIGH, smooth::HARSH_LOW, smooth::HARSH_HIGH, smooth::OUTPUT,
            smooth::BYPASS, smooth::REALTIME, NO,
        ],
    ),
];
const EQ_PAGES: [(&str, [usize; 8]); eq::BANDS] = {
    const NAMES: [&str; eq::BANDS] = ["Band 1", "Band 2", "Band 3", "Band 4", "Band 5", "Band 6", "Band 7", "Band 8"];
    let mut pages = [("", [0; 8]); eq::BANDS];
    let mut b = 0;
    while b < eq::BANDS {
        let at = b * eq::PER_BAND;
        pages[b] = (NAMES[b], [at, at + 1, at + 2, at + 3, at + 4, at + 5, at + 6, at + 7]);
        b += 1;
    }
    pages
};
fn module_pages(m: Module) -> &'static [(&'static str, [usize; 8])] {
    match m {
        Module::Gate => &PAGES,
        Module::Eq => &EQ_PAGES,
        Module::Comp => &COMP_PAGES,
        Module::Smooth => &SMOOTH_PAGES,
        Module::Tape => &TAPE_PAGES,
        Module::Limiter => &LIMITER_PAGES,
        Module::Clip => &CLIP_PAGES,
        Module::Pop => &POP_PAGES,
    }
}
/// Section, page name and parameters.
fn page(kind: Kind, index: usize) -> Option<(&'static str, &'static str, [usize; 8])> {
    let of = |pages: &[(&'static str, [usize; 8])], i: usize| pages.get(i).copied();
    if let Some(m) = kind.module() {
        return of(module_pages(m), index).map(|(name, ids)| ("Dope", name, ids));
    }
    if kind == Kind::Align {
        return of(&ALIGN_PAGES, index).map(|(name, ids)| ("Dope", name, ids));
    }
    let on = |m: Module| m.chain_base() + m.bypass();
    if index == 0 {
        return Some(("Chain", "Chain", rack::MODULES.map(on)));
    }
    if index == 1 {
        let ids = [rack::ORDER, rack::CHAIN_OUTPUT, rack::CHAIN_BYPASS, rack::chain_delta(), NO, NO, NO, NO];
        return Some(("Chain", "Chain Output", ids));
    }
    let mut left = index - 2;
    for m in rack::MODULES {
        let pages = module_pages(m);
        if let Some((name, ids)) = of(pages, left) {
            return Some((m.name(), name, ids.map(|i| if i == NO { NO } else { m.chain_index(i) })));
        }
        left -= pages.len();
    }
    None
}
unsafe extern "C" fn remote_count(plugin: *const clap_plugin) -> u32 {
    let kind = this(plugin).kind;
    (0..).take_while(|&i| page(kind, i).is_some()).count() as u32
}
unsafe extern "C" fn remote_get(plugin: *const clap_plugin, index: u32, out: *mut clap_remote_controls_page) -> bool {
    let Some((section, name, ids)) = page(this(plugin).kind, index as usize) else { return false };
    let page = &mut *out;
    copy_str(page.section_name.as_mut_ptr(), page.section_name.len(), section);
    copy_str(page.page_name.as_mut_ptr(), page.page_name.len(), name);
    page.page_id = index;
    page.param_ids = ids.map(|i| if i != NO { i as clap_id } else { CLAP_INVALID_ID });
    page.is_for_preset = false;
    true
}

static TIMER: clap_plugin_timer_support = clap_plugin_timer_support { on_timer: Some(on_timer) };
unsafe extern "C" fn on_timer(plugin: *const clap_plugin, id: clap_id) {
    if main(this(plugin)).timer == Some(id) {
        gui_tick(plugin);
    } else {
        finish_learning(this(plugin));
    }
}
unsafe fn gui_tick(plugin: *const clap_plugin) {
    let p = this(plugin);
    finish_learning(p);
    if let Some(gui) = &mut main(p).gui {
        gui.tick();
        if p.shared.preset_loaded.swap(false, Relaxed) {
            preset_loaded(p.host);
        }
    }
}

unsafe fn preset_loaded(host: *const clap_host) {
    if let Some(params) = host_ext::<clap_host_params>(host, CLAP_EXT_PARAMS) {
        if let Some(rescan) = params.rescan {
            rescan(host, CLAP_PARAM_RESCAN_VALUES);
        }
        if let Some(flush) = params.request_flush {
            flush(host);
        }
    }
    if let Some(mark) = host_ext::<clap_host_state>(host, CLAP_EXT_STATE).and_then(|h| h.mark_dirty) {
        mark(host);
    }
}

static GUI: clap_plugin_gui = clap_plugin_gui {
    is_api_supported: Some(gui_supported),
    get_preferred_api: Some(gui_preferred),
    create: Some(gui_create),
    destroy: Some(gui_destroy),
    set_scale: Some(gui_set_scale),
    get_size: Some(gui_get_size),
    can_resize: Some(gui_can_resize),
    get_resize_hints: Some(gui_hints),
    adjust_size: Some(gui_adjust),
    set_size: Some(gui_set_size),
    set_parent: Some(gui_set_parent),
    set_transient: Some(gui_set_transient),
    suggest_title: Some(gui_title),
    show: Some(gui_show),
    hide: Some(gui_hide),
};
const WINDOW_API: &CStr = if cfg!(windows) {
    CLAP_WINDOW_API_WIN32
} else if cfg!(target_os = "macos") {
    CLAP_WINDOW_API_COCOA
} else {
    CLAP_WINDOW_API_X11
};
unsafe extern "C" fn gui_supported(_: *const clap_plugin, api: *const c_char, floating: bool) -> bool {
    !floating && !api.is_null() && CStr::from_ptr(api) == WINDOW_API
}
unsafe extern "C" fn gui_preferred(_: *const clap_plugin, api: *mut *const c_char, floating: *mut bool) -> bool {
    *api = WINDOW_API.as_ptr();
    *floating = false;
    true
}
unsafe extern "C" fn gui_create(plugin: *const clap_plugin, api: *const c_char, floating: bool) -> bool {
    if !gui_supported(plugin, api, floating) {
        return false;
    }
    let p = this(plugin);
    let m = main(p);
    if m.gui.is_some() {
        return false;
    }
    let host = p.host;
    let request_flush = host_ext::<clap_host_params>(host, CLAP_EXT_PARAMS).and_then(|h| h.request_flush);
    let notify = Box::new(move || {
        if let Some(f) = request_flush {
            unsafe { f(host) }
        }
    });
    let Some(mut gui) = Gui::new(p.kind, p.shared.clone(), notify) else { return false };
    gui.set_scale(m.scale);
    // Windows and macOS have timers of their own, which work in hosts that offer none.
    #[cfg(not(target_os = "linux"))]
    gui.on_timer(Box::new(move || unsafe { gui_tick(plugin) }));
    #[cfg(target_os = "linux")]
    {
        let mut id = CLAP_INVALID_ID;
        match host_ext::<clap_host_timer_support>(host, CLAP_EXT_TIMER_SUPPORT).and_then(|t| t.register_timer) {
            Some(register) if register(host, 16, &mut id) => m.timer = Some(id),
            _ => return false,
        }
    }
    m.gui = Some(gui);
    true
}
unsafe extern "C" fn gui_destroy(plugin: *const clap_plugin) {
    let p = this(plugin);
    let m = main(p);
    if let Some(id) = m.timer.take() {
        if let Some(unregister) =
            host_ext::<clap_host_timer_support>(p.host, CLAP_EXT_TIMER_SUPPORT).and_then(|t| t.unregister_timer)
        {
            unregister(p.host, id);
        }
    }
    m.gui = None;
}
unsafe extern "C" fn gui_set_scale(plugin: *const clap_plugin, scale: f64) -> bool {
    // macOS measures in points, whatever the screen.
    if cfg!(target_os = "macos") || !(0.25..=8.0).contains(&scale) {
        return false;
    }
    let m = main(this(plugin));
    m.scale = scale;
    if let Some(g) = &mut m.gui {
        g.set_scale(scale);
    }
    true
}
unsafe extern "C" fn gui_get_size(plugin: *const clap_plugin, w: *mut u32, h: *mut u32) -> bool {
    let Some(g) = &main(this(plugin)).gui else { return false };
    (*w, *h) = g.size();
    true
}
unsafe extern "C" fn gui_can_resize(_: *const clap_plugin) -> bool {
    true
}
unsafe extern "C" fn gui_hints(plugin: *const clap_plugin, hints: *mut clap_gui_resize_hints) -> bool {
    let (w, h) = crate::gui::base_size(this(plugin).kind);
    *hints = clap_gui_resize_hints {
        can_resize_horizontally: true,
        can_resize_vertically: true,
        preserve_aspect_ratio: true,
        aspect_ratio_width: w as u32,
        aspect_ratio_height: h as u32,
    };
    true
}
unsafe extern "C" fn gui_adjust(plugin: *const clap_plugin, w: *mut u32, h: *mut u32) -> bool {
    (*w, *h) = crate::gui::fit(this(plugin).kind, *w, *h);
    true
}
unsafe extern "C" fn gui_set_size(plugin: *const clap_plugin, w: u32, h: u32) -> bool {
    match &mut main(this(plugin)).gui {
        Some(g) => g.set_size(w, h),
        None => false,
    }
}
unsafe extern "C" fn gui_set_parent(plugin: *const clap_plugin, window: *const clap_window) -> bool {
    let w = &*window;
    if CStr::from_ptr(w.api) != WINDOW_API {
        return false;
    }
    match &mut main(this(plugin)).gui {
        Some(g) => {
            #[cfg(windows)]
            return g.attach(w.specific.win32);
            #[cfg(target_os = "macos")]
            return g.attach(w.specific.cocoa);
            #[cfg(target_os = "linux")]
            g.attach(w.specific.x11)
        },
        None => false,
    }
}
unsafe extern "C" fn gui_set_transient(_: *const clap_plugin, _: *const clap_window) -> bool {
    false
}
unsafe extern "C" fn gui_title(_: *const clap_plugin, _: *const c_char) {}
unsafe extern "C" fn gui_show(plugin: *const clap_plugin) -> bool {
    main(this(plugin)).gui.as_mut().map(|g| g.set_visible(true)).is_some()
}
unsafe extern "C" fn gui_hide(plugin: *const clap_plugin) -> bool {
    main(this(plugin)).gui.as_mut().map(|g| g.set_visible(false)).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A chain saved by 0.2.2, which had 125 parameters and four modules.
    #[test]
    fn older_chains_still_load() {
        let defs = rack::chain_defs();
        let mut data = STATE_MAGIC.to_vec();
        data.extend(125u32.to_le_bytes());
        for i in 0..125u32 {
            let v = if i == 0 { 13.0 } else { defs[i as usize].host_max() };
            data.extend(i.to_le_bytes());
            data.extend(f64::to_le_bytes(v));
        }
        let v = parse_state(&data, defs).unwrap();
        assert_eq!(defs[0].format(v[0]), "Comp > Gate > Pop > Smooth > EQ > Tape > Limiter > Clip");
        assert_eq!(Module::Tape.chain_base(), 125);
        for m in [Module::Tape, Module::Limiter, Module::Clip, Module::Pop] {
            assert_eq!(v[m.chain_base() + m.bypass()], 1.0, "{} must stay out of old projects", m.name());
        }
    }
}
