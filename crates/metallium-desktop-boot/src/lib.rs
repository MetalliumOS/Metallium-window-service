//! The window service's side of the Metallium-OS desktop contract (Metallium-kernel `docs/DESKTOP-INTERFACE.md`).
//!
//! With `make run-window DESKTOP=<this repository>` the screen task calls [`metallium_desktop_run`] instead of starting its console. The window service takes the screen:
//! programs with `permission = display` open windows on `display`; the program with `role = desktop` (the system UI, home) is the shell client that may have the wallpaper,
//! popups and overlays. The service never returns (there is no log-out button in it: that is the system UI's business, through the session service).
#![no_std]
extern crate alloc;

use metallium_window_service_os::{run, Config};

pub fn metallium_desktop_run(display: u64, gpu: u64, input: u64, framebuffer: u64, fb_handle: usize, manager: u32, power: u64, control: u64, sessions: u64) {
    // This crate's copy of `metallium-driver-rt` has its own statics: like every boot service, the screen task lets the kernel choose mapping addresses.
    metallium_driver_rt::auto_maps();
    run(Config { display, gpu, input, framebuffer, fb_handle, manager: (manager != 0).then_some(manager), power: (power != 0).then_some(power), control, sessions });
}
