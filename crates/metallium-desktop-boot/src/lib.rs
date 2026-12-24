//! The window service's side of the Metallium-OS desktop contract (Metallium-kernel `docs/DESKTOP-INTERFACE.md`).
//!
//! With `make run-window DESKTOP=<this repository>` the screen task calls [`metallium_desktop_run`] instead of starting its console. The window service takes the screen:
//! programs with `permission = display` open windows on `display`; the program with `role = desktop` (the system UI, home) is the shell client that may have the wallpaper,
//! popups and overlays. The service never returns (there is no log-out button in it: that is the system UI's business, through the session service).
#![no_std]
extern crate alloc;

use metallium_window_service_os::{login_then_run, run, Config};

pub fn metallium_desktop_run(display: u64, gpu: u64, input: u64, framebuffer: u64, fb_handle: usize, manager: u32, power: u64, control: u64, sessions: u64) {
    // This crate's copy of `metallium-driver-rt` has its own statics: like every boot service, the screen task lets the kernel choose mapping addresses.
    metallium_driver_rt::auto_maps();
    run(Config { display, gpu, input, framebuffer, fb_handle, manager: (manager != 0).then_some(manager), power: (power != 0).then_some(power), control, sessions, store: 0 });
}

/// The window service before anybody is logged in: its lock screen is the login screen (`docs/DESKTOP-INTERFACE.md`, *Logging in*). The screen task calls it first,
/// and it has the screen from then on: a locked data volume's passphrase is asked for first, a damaged volume is said to be (and nothing more happens), and with no
/// account yet it is the setup screen, which makes the first user and logs them in. There is no other login screen behind it. It returns false at once, having
/// started nothing, only where there is no session service (the conductor's test modes). Otherwise somebody logs in, `session` (the screen task's) waits for that
/// session's program manager and returns `[display, manager, power, control]` as `metallium_desktop_run` takes them, and the service goes on as the desktop with
/// the same screen: it does not return. `resumed`: the kernel built the screen task again while a session had the screen (it crashed, or a debugging build pushed a new window service):
/// there is no login screen then, the screen task hands the session over as after a login.
pub fn metallium_desktop_login(gpu: u64, input: u64, framebuffer: u64, fb_handle: usize, store: u64, sessions: u64, session: fn() -> [u64; 4], resumed: bool) -> bool {
    metallium_driver_rt::auto_maps();
    let cfg = Config { display: 0, gpu, input, framebuffer, fb_handle, manager: None, power: None, control: 0, sessions, store };
    login_then_run(cfg, session, resumed)
}

