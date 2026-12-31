//! Tiny X11 host: loads a .clap, shows its GUI, plays a synthetic drum loop through it (silently)
//! and works the controls with synthetic mouse events. Usage: minihost <plugin.clap> <screenshot dir> [align|comp|eq|smooth|chain]

use clap_sys::ext::{gui::*, params::*, timer_support::*};
use clap_sys::{audio_buffer::*, entry::*, events::*, factory::plugin_factory::*, host::*, process::*};
use std::ffi::{c_char, c_void, CStr, CString};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering::*};
use std::time::{Duration, Instant};
use x11_dl::xlib::*;

static TIMERS: AtomicU32 = AtomicU32::new(0);
static BEGINS: AtomicU32 = AtomicU32::new(0);
static ENDS: AtomicU32 = AtomicU32::new(0);
static VALUES: AtomicU32 = AtomicU32::new(0);
static RESCANS: AtomicU32 = AtomicU32::new(0);
/// The preset bar, above everything the scenes click on
const BAR: i32 = 34;

unsafe extern "C" fn nop(_: *const clap_host) {}
unsafe extern "C" fn reg(_: *const clap_host, _: u32, id: *mut u32) -> bool { *id = 7; TIMERS.fetch_add(1, SeqCst); true }
unsafe extern "C" fn unreg(_: *const clap_host, id: u32) -> bool { TIMERS.fetch_sub(1, SeqCst); id == 7 }
static TIMER: clap_host_timer_support = clap_host_timer_support { register_timer: Some(reg), unregister_timer: Some(unreg) };
unsafe extern "C" fn rescan(_: *const clap_host, flags: u32) { assert_eq!(flags, CLAP_PARAM_RESCAN_VALUES); RESCANS.fetch_add(1, SeqCst); }
unsafe extern "C" fn clear(_: *const clap_host, _: u32, _: u32) {}
static PARAMS: clap_host_params = clap_host_params { rescan: Some(rescan), clear: Some(clear), request_flush: Some(nop) };
unsafe extern "C" fn host_ext(_: *const clap_host, id: *const c_char) -> *const c_void {
    if CStr::from_ptr(id) == CLAP_EXT_PARAMS { return &PARAMS as *const _ as *const c_void }
    if CStr::from_ptr(id) == CLAP_EXT_TIMER_SUPPORT { &TIMER as *const _ as *const c_void } else { null() }
}
unsafe extern "C" fn no_events(_: *const clap_input_events) -> u32 { 0 }
unsafe extern "C" fn no_event(_: *const clap_input_events, _: u32) -> *const clap_event_header { null() }
unsafe extern "C" fn push(_: *const clap_output_events, e: *const clap_event_header) -> bool {
    match (*e).type_ {
        CLAP_EVENT_PARAM_GESTURE_BEGIN => &BEGINS,
        CLAP_EVENT_PARAM_GESTURE_END => &ENDS,
        _ => &VALUES,
    }.fetch_add(1, SeqCst);
    true
}

fn drums(i: u64, noise: &mut u32) -> f32 {
    *noise = noise.wrapping_mul(1664525).wrapping_add(1013904223);
    let n = *noise as f32 / u32::MAX as f32 * 2.0 - 1.0;
    let beat = (i % 24000) as f32 / 48000.0;
    let step = i / 24000 % 2;
    let kick = if step == 0 { (beat * 52.0 * 6.283 + 6.0 * (-beat * 40.0).exp()).sin() * (-beat * 14.0).exp() * 0.8 } else { 0.0 };
    let snare = if step == 1 { n * (-beat * 22.0).exp() * 0.5 } else { 0.0 };
    kick + snare + n * 0.006
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let shots = args.get(2).cloned().unwrap_or(".".into());
    let scene = args.get(3).map_or("gate", |a| a.as_str());
    let align = scene == "align";
    let index = ["gate", "align", "comp", "eq", "smooth", "chain", "limiter", "tape", "clip", "pop"].iter().position(|s| *s == scene || (scene == "presets" && *s == "comp")).expect("unknown scene");
    let home = std::env::temp_dir().join(format!("minihost-{}", std::process::id()));
    std::env::set_var("XDG_DATA_HOME", &home); // never the user's own presets
    unsafe {
        let lib = libloading::Library::new(&args[1]).unwrap();
        let entry: libloading::Symbol<*const clap_plugin_entry> = lib.get(b"clap_entry\0").unwrap();
        let entry = &**entry;
        assert!(entry.init.unwrap()(CString::new(args[1].as_str()).unwrap().as_ptr()));
        let f = &*(entry.get_factory.unwrap()(CLAP_PLUGIN_FACTORY_ID.as_ptr()) as *const clap_plugin_factory);
        let host = clap_host {
            clap_version: clap_sys::version::CLAP_VERSION, host_data: null_mut(), name: c"minihost".as_ptr(), vendor: c"".as_ptr(),
            url: c"".as_ptr(), version: c"0".as_ptr(), get_extension: Some(host_ext), request_restart: Some(nop),
            request_process: Some(nop), request_callback: Some(nop),
        };
        let p = f.create_plugin.unwrap()(f, &host, (*f.get_plugin_descriptor.unwrap()(f, index as u32)).id);
        assert!((*p).init.unwrap()(p));
        let ext = |id: &CStr| (*p).get_extension.unwrap()(p, id.as_ptr());
        let gui = &*(ext(CLAP_EXT_GUI) as *const clap_plugin_gui);
        let timer = &*(ext(CLAP_EXT_TIMER_SUPPORT) as *const clap_plugin_timer_support);
        let params = &*(ext(CLAP_EXT_PARAMS) as *const clap_plugin_params);
        assert!((*p).activate.unwrap()(p, 48000.0, 1, 1024));
        (*p).start_processing.unwrap()(p);

        let x = Xlib::open().unwrap();
        let d = (x.XOpenDisplay)(null());
        assert!(!d.is_null(), "no X display");
        let (mut w, mut h) = (0, 0);
        assert!(gui.create.unwrap()(p, CLAP_WINDOW_API_X11.as_ptr(), false));
        assert!(gui.get_size.unwrap()(p, &mut w, &mut h));
        let parent = (x.XCreateSimpleWindow)(d, (x.XDefaultRootWindow)(d), 0, 0, w, h, 0, 0, 0);
        (x.XMapWindow)(d, parent);
        (x.XSync)(d, 0);
        assert!(gui.set_parent.unwrap()(p, &clap_window { api: CLAP_WINDOW_API_X11.as_ptr(), specific: clap_window_handle { x11: parent } }));
        assert!(gui.show.unwrap()(p));
        let child = || {
            let (mut root, mut par, mut kids, mut n) = (0, 0, null_mut(), 0);
            (x.XQueryTree)(d, parent, &mut root, &mut par, &mut kids, &mut n);
            assert_eq!(n, 1);
            *kids
        };
        let child = child();

        let (mut at, mut noise) = (0u64, 1u32);
        let mut far = std::collections::VecDeque::from(vec![0f32; 149]); // the reference: 3.1 ms late and flipped
        let (draw, ticks) = (std::cell::Cell::new(Duration::ZERO), std::cell::Cell::new(0u32));
        let mut run = |seconds: f64| {
            let start = Instant::now();
            while start.elapsed().as_secs_f64() < seconds {
                let mut l: Vec<f32> = (0..768).map(|i| drums(at + i, &mut noise)).collect();
                at += 768;
                let mut r = l.clone();
                let mut ch = [l.as_mut_ptr(), r.as_mut_ptr()];
                let main = clap_audio_buffer { data32: ch.as_mut_ptr(), data64: null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
                let mut out = main;
                let mut k: Vec<f32> = l.iter().map(|&s| { far.push_back(s * -0.5); far.pop_front().unwrap() }).collect();
                let mut kch = [k.as_mut_ptr(); 2];
                let inputs = [main, clap_audio_buffer { data32: kch.as_mut_ptr(), ..main }];
                let ie = clap_input_events { ctx: null_mut(), size: Some(no_events), get: Some(no_event) };
                let oe = clap_output_events { ctx: null_mut(), try_push: Some(push) };
                // The gate gets one input port only: a host may leave the sidechain unconnected.
                let proc = clap_process { steady_time: -1, frames_count: 768, transport: null(), audio_inputs: inputs.as_ptr(), audio_outputs: &mut out,
                    audio_inputs_count: 1 + align as u32, audio_outputs_count: 1, in_events: &ie, out_events: &oe };
                (*p).process.unwrap()(p, &proc);
                let t = Instant::now();
                timer.on_timer.unwrap()(p, 7);
                draw.set(draw.get() + t.elapsed());
                ticks.set(ticks.get() + 1);
                std::thread::sleep(Duration::from_millis(16).saturating_sub(t.elapsed()));
            }
        };
        let shot = |name: &str| {
            let ok = std::process::Command::new("import").args(["-window", &parent.to_string(), &format!("{shots}/{name}.png")]).status();
            assert!(ok.unwrap().success());
        };
        let clock = std::cell::Cell::new(1000u64);
        let mouse = |kind: i32, mx: i32, my: i32, button: u32| {
            let my = my + BAR;
            let mut e: XEvent = std::mem::zeroed();
            clock.set(clock.get() + 100);
            if kind == MotionNotify {
                e.motion = XMotionEvent { type_: kind, serial: 0, send_event: 1, display: d, window: child, root: 0, subwindow: 0, time: clock.get(), x: mx, y: my, x_root: 0, y_root: 0, state: 0, is_hint: 0, same_screen: 1 };
            } else {
                e.button = XButtonEvent { type_: kind, serial: 0, send_event: 1, display: d, window: child, root: 0, subwindow: 0, time: clock.get(), x: mx, y: my, x_root: 0, y_root: 0, state: 0, button, same_screen: 1 };
            }
            (x.XSendEvent)(d, child, 0, 0, &mut e);
            (x.XFlush)(d);
        };
        let click = |mx, my| { clock.set(clock.get() + 1000); mouse(ButtonPress, mx, my, 1); mouse(ButtonRelease, mx, my, 1); };
        let value = |id: u32| { let mut v = 0.0; params.get_value.unwrap()(p, id, &mut v); v };

        if align {
            shot("5-align-idle");
            run(1.0);
            click(110, 380);
            run(1.0);
            shot("6-align-listening");
            run(6.0);
            println!("align draw: {:.2} ms per frame", draw.get().as_secs_f64() * 1000.0 / ticks.get() as f64);
            shot("7-aligned");
            assert!((value(0) * 20.0 - 10.0 - 149.0 / 48.0).abs() < 0.02 && value(1) == 1.0 && value(3) == 0.0, "{} {}", value(0), value(1));
            println!("ok");
            return;
        }
        let drag = |from: (i32, i32), to: (i32, i32)| {
            clock.set(clock.get() + 1000);
            mouse(MotionNotify, from.0, from.1, 0);
            mouse(ButtonPress, from.0, from.1, 1);
            for i in 1..=10 { mouse(MotionNotify, from.0 + (to.0 - from.0) * i / 10, from.1 + (to.1 - from.1) * i / 10, 0); }
        };
        let up = |at: (i32, i32)| mouse(ButtonRelease, at.0, at.1, 1);
        let double = |x: i32, y: i32| { click(x, y); mouse(ButtonPress, x, y, 1); mouse(ButtonRelease, x, y, 1); };
        let cost = || println!("{scene} draw: {:.2} ms per frame", draw.get().as_secs_f64() * 1000.0 / ticks.get() as f64);
        let near = |id: u32, want: f64, slack: f64| assert!((value(id) - want).abs() < slack, "{scene}: parameter {id} is {}, not {want}", value(id));
        // On the plot of the equaliser and Smooth: a point by its host values, near the middle, where the glass is flat.
        let plot = |u: f64, v: f64, top: f64| ((24.0 + u * 868.0) as i32, (84.0 + top + (1.0 - v) * 282.0) as i32);
        match scene {
            "presets" => {
                let folder = home.join("dope/presets/Dope Comp");
                let files = || {
                    let mut n: Vec<_> = std::fs::read_dir(&folder).into_iter().flatten().map(|f| f.unwrap().file_name().into_string().unwrap()).collect();
                    n.sort();
                    n
                };
                let press = |sym: u32, shift: bool| {
                    let mut e: XEvent = std::mem::zeroed();
                    let code = (x.XKeysymToKeycode)(d, sym as u64) as u32;
                    e.key = XKeyEvent { type_: KeyPress, serial: 0, send_event: 1, display: d, window: child, root: 0, subwindow: 0, time: 0, x: 0, y: 0, x_root: 0, y_root: 0, state: shift as u32, keycode: code, same_screen: 1 };
                    (x.XSendEvent)(d, child, 0, 0, &mut e);
                    (x.XFlush)(d);
                };
                let kind = |s: &str| s.chars().for_each(|c| press(c.to_ascii_lowercase() as u32, c.is_ascii_uppercase()));
                let (name, save, save_as, back, on) = ((200, 17 - BAR), (416, 17 - BAR), (498, 17 - BAR), (25, 17 - BAR), (55, 17 - BAR));
                let knob = |id: u32, x: i32, by: i32| { let v = value(id); drag((x, 370), (x, 370 - by)); up((x, 370 - by)); (id, v) };
                run(1.0);
                assert!(!home.exists(), "nothing is written until something is saved");
                shot("30-presets-default");
                let was = knob(1, 66, 30); // Threshold
                click(908, 23); // Bypass, which presets leave alone
                run(0.3);
                click(save.0, save.1); // nothing to overwrite yet, so it asks for a name
                run(0.2);
                shot("31-presets-naming");
                kind("Drum Buss");
                press(x11_dl::keysym::XK_BackSpace, false);
                run(0.2);
                press(x11_dl::keysym::XK_Return, false);
                run(0.2);
                assert_eq!(files(), ["Drum Bus.dopepreset"]);
                let drum = value(1);
                assert!((drum - was.1 - 0.15).abs() < 1e-6);
                knob(1, 66, -60);
                click(save_as.0, save_as.1);
                run(0.2);
                press(x11_dl::keysym::XK_Return, false); // the suggested name
                run(0.2);
                assert_eq!(files(), ["Drum Bus.dopepreset", "Preset 1.dopepreset"]);
                let second = value(1);
                assert!((second - drum).abs() > 0.2);
                let begun = RESCANS.load(SeqCst);
                click(back.0, back.1);
                run(0.2);
                assert!((value(1) - drum).abs() < 1e-9 && value(17) == 1.0);
                click(back.0, back.1); // Default
                run(0.2);
                assert!((value(1) - was.1).abs() < 1e-9 && value(17) == 1.0);
                click(on.0, on.1);
                click(on.0, on.1);
                run(0.2);
                assert!((value(1) - second).abs() < 1e-9);
                assert_eq!(RESCANS.load(SeqCst) - begun, 4 - 1, "two loads in one frame need one rescan");
                // Change it and save over it
                knob(1, 66, 10);
                run(0.1);
                click(save.0, save.1);
                run(0.1);
                let third = value(1);
                click(back.0, back.1);
                click(on.0, on.1);
                run(0.1);
                assert!((value(1) - third).abs() < 1e-9 && (third - second).abs() > 0.03);
                // A name in use asks before it replaces
                click(save_as.0, save_as.1);
                kind("Drum Bus");
                press(x11_dl::keysym::XK_Return, false);
                run(0.2);
                shot("32-presets-replace");
                press(x11_dl::keysym::XK_Escape, false);
                click(name.0, name.1); // the list
                run(0.3);
                mouse(MotionNotify, 200, 32 + 24, 0);
                run(0.3);
                shot("33-presets-list");
                click(200, 5 + 24 + 10); // Drum Bus, over the display, which must not react
                run(0.3);
                assert!((value(1) - drum).abs() < 1e-9);
                shot("34-presets-loaded");
                click(name.0, name.1);
                click(510, 5 + 24 + 10); // Delete
                run(0.1);
                assert_eq!(files().len(), 2);
                click(510, 5 + 24 + 10); // sure
                run(0.1);
                assert_eq!(files(), ["Preset 1.dopepreset"]);
                click(700, 500);
                run(0.3);
                shot("35-presets-deleted");
                print!("{}", std::fs::read_to_string(folder.join("Preset 1.dopepreset")).unwrap());
                std::fs::remove_dir_all(&home).unwrap();
            }
            "comp" => {
                run(3.0);
                shot("8-comp");
                click(284, 23); // Punch
                click(700, 554); // auto release
                drag((60, 370), (60, 410)); // threshold down
                up((60, 410));
                run(2.0);
                assert_eq!((value(0), value(7)), (1.0, 1.0));
                near(1, 62.0 / 80.0 - 0.2, 1e-6);
                shot("9-comp-edited");
            }
            "eq" => {
                run(1.0);
                shot("10-eq-empty");
                let (a, b) = (plot(0.5, 0.5, 0.0), plot(0.62, 0.75, 0.0));
                double(a.0, a.1);
                run(0.1);
                assert_eq!(value(0), 1.0);
                near(2, 0.5, 0.01);
                drag(a, b);
                up(b);
                run(0.1);
                near(2, 0.62, 0.02);
                near(3, 0.75, 0.03);
                let q = value(4);
                mouse(ButtonPress, b.0, b.1, 4);
                run(0.1);
                near(4, q + 0.02, 1e-6);
                let c = plot(0.3, 0.35, 0.0);
                double(c.0, c.1); // second band
                run(0.1);
                assert_eq!(value(8), 1.0);
                drag((366, 510), (366, 560)); // Dynamic knob of band 2
                up((366, 560));
                click(46, 410); // back to band 1
                click(192, 444); // which becomes a low shelf
                run(2.0);
                near(14, 0.25, 1e-6);
                assert_eq!(value(1), 1.0);
                shot("11-eq");
                double(c.0, c.1);
                run(0.1);
                assert_eq!(value(8), 0.0);
            }
            "smooth" => {
                run(2.0);
                shot("12-smooth");
                let low = value(2);
                let a = ((24.0 + low * 868.0) as i32, 185);
                drag(a, (a.0 - 87, 185)); // the de-ess range starts a tenth lower
                up((a.0 - 87, 185));
                click(700, 567);
                run(1.0);
                near(2, low - 0.1, 0.01);
                assert_eq!(value(10), 1.0);
                shot("13-smooth-removed");
                click(700, 567);
                click(810, 23); // Realtime
                run(0.1);
                assert_eq!((value(10), value(14)), (0.0, 1.0));
                (*p).deactivate.unwrap()(p); // the restart it asked for
                assert!((*p).activate.unwrap()(p, 48000.0, 1, 1024));
                let latency = &*(ext(clap_sys::ext::latency::CLAP_EXT_LATENCY) as *const clap_sys::ext::latency::clap_plugin_latency);
                assert_eq!(latency.get.unwrap()(p), 0);
                run(1.5);
                shot("18-smooth-realtime");
            }
            "chain" => {
                let (gate, comp, smooth) = (3 + 22, 3 + 23 + 66 + 17, 3 + 23 + 66 + 18 + 13);
                run(1.0);
                shot("14-chain-eq");
                click(190, 40); // the gate's switch
                click(504, 20); // the compressor's tile
                run(1.5);
                assert_eq!((value(gate), value(comp), value(smooth)), (0.0, 0.0, 1.0));
                shot("15-chain-comp");
                drag((504, 20), (202, 20)); // to the front
                run(0.2);
                shot("16-chain-dragging");
                up((202, 20));
                run(0.5);
                assert_eq!(value(0), 13.0, "Comp > Gate > Pop > Smooth > EQ > Tape > Limiter > Clip");
                drag((60, 442), (60, 402)); // a knob in the panel below the strip
                up((60, 402));
                run(0.1);
                near((3 + 23 + 66 + 1) as u32, 62.0 / 80.0 + 0.2, 1e-6);
                click(416, 40); // Smooth on
                click(567, 40); // Tape
                click(718, 40); // Clip
                click(341, 40); // Pop
                click(642, 40); // Limiter
                (*p).stop_processing.unwrap()(p);
                run(0.1);
                (*p).deactivate.unwrap()(p); // the restart it asked for
                assert!((*p).activate.unwrap()(p, 48000.0, 1, 1024));
                run(1.5);
                assert_eq!((value(smooth), value(135), value(152)), (0.0, 0.0, 0.0));
                assert_eq!((value(182), value(191)), (0.0, 0.0), "Clip and Pop are on");
                shot("17-chain-limiter");
                click(820, 95); // the limiter's Delta, among the parameters added later
                run(0.1);
                assert_eq!(value(173), 1.0);
                click(908, 51); // the chain's own
                run(0.1);
                assert_eq!(value(174), 1.0);
                click(740, 20);
                run(1.0);
                shot("23-chain-clip");
                click(438, 20);
                run(1.0);
                shot("19-chain-smooth");
            }
            "pop" => {
                run(1.0);
                drag((60, 370), (60, 300)); // Sensitivity
                up((60, 300));
                run(2.0);
                near(0, 0.85, 1e-6);
                shot("26-pop");
                click(786, 358); // Realtime
                click(820, 23); // Delta
                run(1.0);
                assert_eq!((value(6), value(8)), (1.0, 1.0));
                shot("27-pop-realtime");
            }
            "clip" => {
                run(1.0);
                drag((60, 370), (60, 325)); // Drive
                up((60, 325));
                run(2.0);
                near(0, 0.725, 1e-6);
                shot("24-clip");
                drag((302, 370), (302, 440)); // Knee up from 3 dB is a drag up; down reaches hard
                up((302, 440));
                run(0.3);
                assert_eq!(value(2), 0.0);
                drag((302, 370), (302, 230));
                up((302, 230));
                click(700, 380); // reset the highest peaks
                click(700, 502); // no true-peak ceiling
                click(820, 23); // Delta
                run(1.0);
                assert_eq!((value(4), value(6)), (0.0, 1.0));
                near(2, 0.7, 1e-6);
                shot("25-clip-soft");
            }
            "limiter" => {
                run(1.0);
                drag((60, 370), (60, 330)); // Drive
                up((60, 330));
                run(2.0);
                near(0, 0.7, 1e-6);
                shot("20-limiter");
                click(700, 502); // no ceiling
                click(820, 23); // Delta
                run(0.5);
                assert_eq!((value(15), value(17)), (0.0, 1.0));
                shot("21-limiter-delta");
            }
            "tape" => {
                run(1.0);
                click(197, 23); // 7.5 ips
                drag((60, 370), (60, 310)); // Drive
                up((60, 310));
                run(2.0);
                assert_eq!(value(0), 0.0);
                shot("22-tape");
            }
            _ => {}
        }
        if scene != "gate" {
            cost();
            assert_eq!(BEGINS.load(SeqCst), ENDS.load(SeqCst));
            gui.destroy.unwrap()(p);
            assert_eq!(TIMERS.load(SeqCst), 0);
            (*p).deactivate.unwrap()(p);
            (*p).destroy.unwrap()(p);
            println!("ok");
            return;
        }
        run(3.5);
        println!("draw: {:.2} ms per frame", draw.get().as_secs_f64() * 1000.0 / ticks.get() as f64);
        shot("1-default");

        let before = value(1);
        clock.set(clock.get() + 1000);
        mouse(ButtonPress, 60, 370, 1); // threshold knob, 40 px up = +0.2
        for i in 1..=8 { mouse(MotionNotify, 60, 370 - i * 5, 0); }
        mouse(ButtonRelease, 60, 330, 1);
        click(368, 23); // style: Vocal
        click(135, 492); // external key
        click(900, 332); // lookahead on
        clock.set(clock.get() + 1000);
        mouse(ButtonPress, 200, 520, 1); // drag the high-pass edge right
        mouse(MotionNotify, 287, 520, 0);
        mouse(ButtonRelease, 287, 520, 1);
        mouse(ButtonPress, 375, 370, 4); // wheel up on Knee
        run(0.6);
        assert!((value(1) - before - 0.2).abs() < 1e-6, "threshold {} -> {}", before, value(1));
        assert_eq!((value(0), value(11), value(10)), (2.0, 1.0, 1.0));
        assert!((value(13) - 0.375).abs() < 1e-6, "{}", value(13));
        assert!((value(4) - 0.17).abs() < 1e-6, "{}", value(4));
        shot("2-edited");
        click(60, 370);
        mouse(ButtonPress, 60, 370, 1); // second press within 350 ms: reset
        mouse(ButtonRelease, 60, 370, 1);
        click(60, 492);
        click(628, 23); // Ducking
        run(2.0);
        assert_eq!(value(1), before);
        assert_eq!(BEGINS.load(SeqCst), ENDS.load(SeqCst));
        println!("gestures: {} begun, {} ended, {} values", BEGINS.load(SeqCst), ENDS.load(SeqCst), VALUES.load(SeqCst));
        shot("3-ducking");

        let (mut rw, mut rh) = (1500, 798);
        gui.adjust_size.unwrap()(p, &mut rw, &mut rh);
        assert_eq!((rw, rh), (1201, 798));
        (x.XResizeWindow)(d, parent, rw, rh);
        (x.XSync)(d, 0);
        assert!(gui.set_size.unwrap()(p, rw, rh));
        click(282 * 5 / 4, 57 * 5 / 4 - BAR); // Clean... scaled hit testing
        run(0.5);
        shot("4-resized");

        // Hosts may kill the parent first; that must not take the process down.
        (x.XDestroyWindow)(d, parent);
        (x.XSync)(d, 0);
        run(0.1);
        gui.destroy.unwrap()(p);
        assert_eq!(TIMERS.load(SeqCst), 0);
        assert!(gui.create.unwrap()(p, CLAP_WINDOW_API_X11.as_ptr(), false)); // reopen
        gui.destroy.unwrap()(p);
        (*p).stop_processing.unwrap()(p);
        (*p).deactivate.unwrap()(p);
        (*p).destroy.unwrap()(p);
        println!("ok");
    }
}
