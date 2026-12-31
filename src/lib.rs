//! The Dope series: every plugin, in one CLAP file.

pub mod align;
pub mod clip;
pub mod comp;
pub mod limiter;
pub mod tape;
pub mod dsp;
pub mod eq;
pub mod fft;
pub mod gui;
pub mod params;
pub mod pop;
pub mod presets;
pub mod plugin;
pub mod rack;
pub mod shared;
pub mod smooth;

use clap_sys::{entry::clap_plugin_entry, version::CLAP_VERSION};

#[allow(non_upper_case_globals)]
#[no_mangle]
pub static clap_entry: clap_plugin_entry = clap_plugin_entry {
    clap_version: CLAP_VERSION,
    init: Some(plugin::entry_init),
    deinit: Some(plugin::entry_deinit),
    get_factory: Some(plugin::entry_get_factory),
};
