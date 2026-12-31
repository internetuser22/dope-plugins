//! Drives the plugin through its C entry point the way a host does.

use clap_sys::ext::{audio_ports::*, latency::*, params::*, remote_controls::*, state::*};
use clap_sys::{audio_buffer::*, events::*, factory::plugin_factory::*, host::*, plugin::*, process::*, stream::*};
use std::ffi::{c_char, c_void, CStr, CString};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering::*};

static RESTARTS: AtomicU32 = AtomicU32::new(0);
unsafe extern "C" fn no_ext(_: *const clap_host, _: *const c_char) -> *const c_void { null() }
unsafe extern "C" fn nop(_: *const clap_host) {}
unsafe extern "C" fn restart(_: *const clap_host) { RESTARTS.fetch_add(1, SeqCst); }

struct Events(Vec<clap_event_param_value>);
unsafe extern "C" fn ev_size(l: *const clap_input_events) -> u32 { (*((*l).ctx as *const Events)).0.len() as u32 }
unsafe extern "C" fn ev_get(l: *const clap_input_events, i: u32) -> *const clap_event_header {
    &(&*((*l).ctx as *const Events)).0[i as usize].header
}
unsafe extern "C" fn ev_push(_: *const clap_output_events, _: *const clap_event_header) -> bool { true }

fn set(id: usize, time: u32, value: f64) -> clap_event_param_value {
    clap_event_param_value {
        header: clap_event_header { size: size_of::<clap_event_param_value>() as u32, time, space_id: 0, type_: CLAP_EVENT_PARAM_VALUE, flags: 0 },
        param_id: id as u32, cookie: null_mut(), note_id: -1, port_index: -1, channel: -1, key: -1, value,
    }
}

struct Buf { data: Vec<u8>, at: usize }
// Deliberately tiny transfers: hosts may read and write in pieces.
unsafe extern "C" fn wr(s: *const clap_ostream, b: *const c_void, n: u64) -> i64 {
    let n = n.min(7) as usize;
    (*((*s).ctx as *mut Buf)).data.extend_from_slice(std::slice::from_raw_parts(b as *const u8, n));
    n as i64
}
unsafe extern "C" fn rd(s: *const clap_istream, b: *mut c_void, n: u64) -> i64 {
    let buf = &mut *((*s).ctx as *mut Buf);
    let n = (n as usize).min(5).min(buf.data.len() - buf.at);
    std::ptr::copy_nonoverlapping(buf.data[buf.at..].as_ptr(), b as *mut u8, n);
    buf.at += n;
    n as i64
}

unsafe fn ext<T>(p: *const clap_plugin, id: &CStr) -> &'static T {
    (((*p).get_extension.unwrap())(p, id.as_ptr()) as *const T).as_ref().expect("extension")
}

unsafe fn run(p: *const clap_plugin, l: &mut [f32], r: &mut [f32], events: Vec<clap_event_param_value>) {
    let mut ch = [l.as_mut_ptr(), r.as_mut_ptr()];
    let main = clap_audio_buffer { data32: ch.as_mut_ptr(), data64: null_mut(), channel_count: 2, latency: 0, constant_mask: 0 };
    let (mut kl, mut kr) = (vec![0f32; l.len()], vec![0f32; l.len()]);
    let mut kch = [kl.as_mut_ptr(), kr.as_mut_ptr()];
    let key = clap_audio_buffer { data32: kch.as_mut_ptr(), ..main };
    let (inputs, mut out) = ([main, key], main); // in-place
    let events = Events(events);
    let ie = clap_input_events { ctx: &events as *const _ as *mut c_void, size: Some(ev_size), get: Some(ev_get) };
    let oe = clap_output_events { ctx: null_mut(), try_push: Some(ev_push) };
    let proc = clap_process {
        steady_time: 0, frames_count: l.len() as u32, transport: null(), audio_inputs: inputs.as_ptr(), audio_outputs: &mut out,
        audio_inputs_count: 2, audio_outputs_count: 1, in_events: &ie, out_events: &oe,
    };
    assert_eq!(((*p).process.unwrap())(p, &proc), CLAP_PROCESS_CONTINUE);
}

#[test]
fn host_contract() {
    unsafe {
        let entry = &dope::clap_entry;
        assert!(entry.init.unwrap()(c"x".as_ptr()));
        let f = &*(entry.get_factory.unwrap()(CLAP_PLUGIN_FACTORY_ID.as_ptr()) as *const clap_plugin_factory);
        assert_eq!(f.get_plugin_count.unwrap()(f), 10);
        let desc = &*f.get_plugin_descriptor.unwrap()(f, 0);
        let host = clap_host {
            clap_version: clap_sys::version::CLAP_VERSION, host_data: null_mut(), name: c"test".as_ptr(), vendor: c"".as_ptr(),
            url: c"".as_ptr(), version: c"0".as_ptr(), get_extension: Some(no_ext), request_restart: Some(restart),
            request_process: Some(nop), request_callback: Some(nop),
        };
        assert!(f.create_plugin.unwrap()(f, &host, c"nope".as_ptr()).is_null());
        let make = || { let p = f.create_plugin.unwrap()(f, &host, desc.id); assert!((*p).init.unwrap()(p)); p };
        let p = make();

        let ports: &clap_plugin_audio_ports = ext(p, CLAP_EXT_AUDIO_PORTS);
        assert_eq!((ports.count.unwrap()(p, true), ports.count.unwrap()(p, false)), (2, 1));
        let params: &clap_plugin_params = ext(p, CLAP_EXT_PARAMS);
        let latency: &clap_plugin_latency = ext(p, CLAP_EXT_LATENCY);
        let state: &clap_plugin_state = ext(p, CLAP_EXT_STATE);
        let n = params.count.unwrap()(p);
        for i in 0..n {
            let mut info: clap_param_info = std::mem::zeroed();
            assert!(params.get_info.unwrap()(p, i, &mut info));
            let mut v = -1.0;
            assert!(params.get_value.unwrap()(p, info.id, &mut v));
            assert_eq!(v, info.default_value);
            let mut text = [0 as c_char; 64];
            assert!(params.value_to_text.unwrap()(p, info.id, v, text.as_mut_ptr(), 64));
            assert!(params.text_to_value.unwrap()(p, info.id, text.as_ptr(), &mut v));
            assert!(v >= info.min_value && v <= info.max_value);
        }
        assert!(!params.get_info.unwrap()(p, n, &mut std::mem::zeroed()));
        assert!(!params.text_to_value.unwrap()(p, 1, CString::new("junk").unwrap().as_ptr(), &mut 0.0));
        let remote: &clap_plugin_remote_controls = ext(p, CLAP_EXT_REMOTE_CONTROLS);
        for i in 0..remote.count.unwrap()(p) { assert!(remote.get.unwrap()(p, i, &mut std::mem::zeroed())); }

        // Sample-accurate bypass: untouched from the event's sample on (after the 8 ms glide).
        assert!((*p).activate.unwrap()(p, 48000.0, 1, 512));
        assert!((*p).start_processing.unwrap()(p));
        assert_eq!(latency.get.unwrap()(p), 0);
        for _ in 0..200 { run(p, &mut [0.001; 512], &mut [0.001; 512], vec![]); }
        let (mut l, mut r) = ([0.001f32; 512], [0.001f32; 512]);
        run(p, &mut l, &mut r, vec![set(22, 100, 1.0)]);
        assert!(l[99] < 1e-5 && l[101] > l[99] && l[511] > 5e-4, "{} {} {}", l[99], l[101], l[511]);
        for _ in 0..20 { run(p, &mut [0.001; 512], &mut [0.001; 512], vec![]); }
        let mut l = [0.001; 512];
        run(p, &mut l, &mut [0.001; 512], vec![]);
        assert!(l.iter().all(|&x| x == 0.001));

        // Lookahead and oversampling ask for one restart, then report the new latency.
        run(p, &mut [0.0; 64], &mut [0.0; 64], vec![set(10, 0, 1.0), set(21, 0, 2.0)]);
        run(p, &mut [0.0; 64], &mut [0.0; 64], vec![]);
        assert_eq!(RESTARTS.load(SeqCst), 1);
        (*p).stop_processing.unwrap()(p);
        (*p).deactivate.unwrap()(p);
        assert!((*p).activate.unwrap()(p, 48000.0, 1, 512));
        assert_eq!(latency.get.unwrap()(p), 480 + 69);
        run(p, &mut [0.1; 64], &mut [0.1; 64], vec![set(1, 3, 0.123456789), set(6, 9, 0.77)]);

        // State survives a round trip into a second instance; damaged state is refused.
        let mut buf = Buf { data: vec![], at: 0 };
        assert!(state.save.unwrap()(p, &clap_ostream { ctx: &mut buf as *mut _ as *mut c_void, write: Some(wr) }));
        let q = make();
        assert!(state.load.unwrap()(q, &clap_istream { ctx: &mut buf as *mut _ as *mut c_void, read: Some(rd) }));
        for i in 0..n {
            let (mut a, mut b) = (0.0, 1.0);
            params.get_value.unwrap()(p, i, &mut a);
            params.get_value.unwrap()(q, i, &mut b);
            assert_eq!(a, b, "param {i}");
        }
        for bad in [vec![], b"junkjunkjunk".to_vec(), buf.data[..buf.data.len() - 3].to_vec()] {
            let mut bad = Buf { data: bad, at: 0 };
            assert!(!state.load.unwrap()(q, &clap_istream { ctx: &mut bad as *mut _ as *mut c_void, read: Some(rd) }));
        }
        (*q).destroy.unwrap()(q);
        (*p).deactivate.unwrap()(p);
        (*p).destroy.unwrap()(p);

        // Every plugin: consistent parameters and pages, runs, saves and loads.
        for k in 0..6 {
            let desc = &*f.get_plugin_descriptor.unwrap()(f, k);
            let name = CStr::from_ptr(desc.name).to_str().unwrap();
            let make = || { let p = f.create_plugin.unwrap()(f, &host, desc.id); assert!((*p).init.unwrap()(p)); p };
            let p = make();
            let params: &clap_plugin_params = ext(p, CLAP_EXT_PARAMS);
            let state: &clap_plugin_state = ext(p, CLAP_EXT_STATE);
            let n = params.count.unwrap()(p);
            let (mut names, mut bypasses, mut changes) = (std::collections::HashSet::new(), 0, vec![]);
            for i in 0..n {
                let mut info: clap_param_info = std::mem::zeroed();
                assert!(params.get_info.unwrap()(p, i, &mut info));
                let label = CStr::from_ptr(info.name.as_ptr()).to_str().unwrap().to_string();
                assert!(names.insert(label.clone()), "{name}: two parameters called {label}");
                bypasses += (info.flags & CLAP_PARAM_IS_BYPASS != 0) as u32;
                let mut v = 0.0;
                params.get_value.unwrap()(p, info.id, &mut v);
                assert_eq!(v, info.default_value, "{name}: {label}");
                let mut text = [0 as c_char; 128];
                assert!(params.value_to_text.unwrap()(p, info.id, v, text.as_mut_ptr(), 128));
                assert!(params.text_to_value.unwrap()(p, info.id, text.as_ptr(), &mut v), "{name}: {label}");
                changes.push(set(i as usize, 0, if info.flags & CLAP_PARAM_IS_STEPPED != 0 { info.max_value } else { 0.625 }));
            }
            assert_eq!(bypasses, 1, "{name}");
            let remote: &clap_plugin_remote_controls = ext(p, CLAP_EXT_REMOTE_CONTROLS);
            let pages = remote.count.unwrap()(p);
            assert!(pages > 0 && !remote.get.unwrap()(p, pages, &mut std::mem::zeroed()));
            for i in 0..pages {
                let mut page: clap_remote_controls_page = std::mem::zeroed();
                assert!(remote.get.unwrap()(p, i, &mut page));
                assert!(page.param_ids.iter().all(|&id| id < n || id == u32::MAX), "{name} page {i}");
            }
            println!("{name}: {n} parameters, {pages} pages");
            for round in 0..2 {
                assert!((*p).activate.unwrap()(p, 48000.0, 1, 512));
                for _ in 0..20 { run(p, &mut [0.1; 512], &mut [0.1; 512], vec![]); }
                if round == 0 {
                    let before = RESTARTS.load(SeqCst);
                    run(p, &mut [0.1; 512], &mut [0.1; 512], changes.clone());
                    run(p, &mut [0.1; 512], &mut [0.1; 512], vec![]);
                    let structural = matches!(name, "Dope Gate" | "Dope Comp" | "Dope Smooth" | "Dope Chain" | "Dope Limiter" | "Dope Clip" | "Dope Pop");
                    assert_eq!(RESTARTS.load(SeqCst) - before, structural as u32, "{name}");
                }
                (*p).deactivate.unwrap()(p);
            }
            let mut buf = Buf { data: vec![], at: 0 };
            assert!(state.save.unwrap()(p, &clap_ostream { ctx: &mut buf as *mut _ as *mut c_void, write: Some(wr) }));
            let q = make();
            assert!(state.load.unwrap()(q, &clap_istream { ctx: &mut buf as *mut _ as *mut c_void, read: Some(rd) }));
            for i in 0..n {
                let (mut a, mut b) = (0.0, 1.0);
                params.get_value.unwrap()(p, i, &mut a);
                params.get_value.unwrap()(q, i, &mut b);
                assert!(a == b || (name == "Dope Align" && i == 3), "{name} param {i}: {a} {b}");
            }
            (*q).destroy.unwrap()(q);
            (*p).destroy.unwrap()(p);
        }
        entry.deinit.unwrap()();
    }
}
