#![no_std]
#![no_main]
// Settings: the system's settings, a list of sections as Android's, each a page of its own. What works is real: the screen's brightness and the system's look
// (through the window service, kept for the next boot by SystemUI), the users (the list), the data partition's space, the clock, and what the machine
// is. What has nothing behind it yet (sound, Bluetooth, the battery, setting the clock, the recovery key) is shown with a note that says so. Wi-Fi: the
// Wi-Fi service's networks and connecting, where the machine has one.
extern crate alloc;
use metallium_programs::permissions::Permission;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use metallium_draw::{FaceId, Rect};
use metallium_programs::app::*;
use metallium_programs::time::SystemTime;
use metallium_programs::*;
use metallium_window::proto::child;
use metallium_window::proto::Lang;
use metallium_window::proto::Battery;
use metallium_window::os::app::{self, AppWindow, View};
use metallium_window::os::{connect, Windows};
use metallium_window::proto::Phase;
use metallium_window::ui::{self, Edit, Frame, Icon, Ink, RowLook, Scroll, TextField, Theme, Tone, Touch};
use metallium_window::User;
use metallium_wifi::page::{self as wp, Failure, State as WState};

#[path = "../wifilink.rs"]
mod wifilink;
use wifilink::WifiLink;


/// The note under what has nothing behind it yet.
const NOT_YET: &str = "Not implemented yet";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    Main,
    Wifi,
    Display,
    /// The system's look.
    Look,
    /// Larger text, high contrast and the language of the system's words.
    Access,
    Sound,
    Bluetooth,
    Battery,
    Storage,
    Users,
    Time,
    /// The zones to choose the machine's from, opened from Date & time.
    Zone,
    About,
    Developer,
    /// The installed programs, and one program's permissions (`SettingsView::app`).
    Apps,
    App,
    /// The packages in internal storage, and one of them (`SettingsView::package`) before it is installed.
    Install,
    Package,
    /// The administrator's: the children's accounts, and one of them (`SettingsView::child`) with what it may do.
    Children,
    Child,
    /// A secured network's passphrase (the network is `SettingsView::join`).
    WifiJoin,
    /// The wallpaper's and the particles' pages, opened from Look & feel.
    Wallpaper,
    Particles,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Page::Main => "Settings",
            Page::Wifi => "Wi-Fi",
            Page::Display => "Display",
            Page::Look => "Look & feel",
            Page::Access => "Accessibility & language",
            Page::Sound => "Sound",
            Page::Bluetooth => "Bluetooth",
            Page::Battery => "Battery",
            Page::Storage => "Storage",
            Page::Users => "Users",
            Page::Children => "Child accounts",
            Page::Child => "Child account",
            Page::Time => "Date & time",
            Page::Zone => "Time zone",
            Page::About => "About",
            Page::Developer => "Developer options",
            Page::Apps => "Apps",
            Page::App => "App",
            Page::Install | Page::Package => "Install from storage",
            Page::WifiJoin => "Join",
            Page::Wallpaper => "Wallpaper",
            Page::Particles => "Particles",
        }
    }
}

impl Page {
    /// A section's symbol on the main page.
    fn icon(self) -> Icon {
        match self {
            Page::Wifi | Page::WifiJoin => Icon::Wifi(0),
            Page::Display => Icon::Display,
            Page::Look | Page::Wallpaper | Page::Particles => Icon::Look,
            Page::Access => Icon::User,
            Page::Sound => Icon::Sound,
            Page::Bluetooth => Icon::Bluetooth,
            Page::Battery => Icon::Battery,
            Page::Storage => Icon::Storage,
            Page::Users | Page::Children | Page::Child => Icon::User,
            Page::Time | Page::Zone => Icon::Time,
            Page::Apps | Page::App | Page::Install | Page::Package => Icon::Apps,
            Page::About | Page::Main => Icon::About,
            Page::Developer => Icon::Code,
        }
    }
}

/// The main page's groups of sections.
const GROUPS: [(&str, &[Page]); 4] = [("Network", &[Page::Wifi, Page::Bluetooth]), ("Device", &[Page::Display, Page::Sound, Page::Battery, Page::Storage]), ("Personal", &[Page::Look, Page::Access, Page::Apps, Page::Children]), ("System", &[Page::Time, Page::About, Page::Developer])];

/// How strong a network is heard, as the Wi-Fi symbol shows it (1 to 3).
fn signal_level(dbm: i32) -> u8 {
    match dbm {
        -60.. => 3,
        -72.. => 2,
        _ => 1,
    }
}

/// The main page's sections, in order.
const SECTIONS: [Page; 14] = [Page::Children, Page::Wifi, Page::Display, Page::Look, Page::Access, Page::Sound, Page::Bluetooth, Page::Battery, Page::Storage, Page::Apps, Page::Users, Page::Time, Page::About, Page::Developer];

/// What a child's switches are for, in the order they show.
const LIMITS: [(u64, &str); 5] = [(child::DEVELOPER, "Developer options"), (child::STORAGE_INSTALL, "Install apps from storage"), (child::USB_INSTALL, "Install apps over USB"), (child::USB_FILES, "Computer access to files"), (child::UNINSTALL, "Uninstall apps")];

/// A child's account as the administrator sees it: what is blocked, and its apps (id, name, blocked).
#[derive(Clone, Default)]
struct Child {
    uid: u32,
    name: String,
    bits: u64,
    apps: Vec<(String, String, bool)>,
}

impl Child {
    fn blocked(&self) -> usize {
        LIMITS.iter().filter(|l| self.bits & l.0 != 0).count() + self.apps.iter().filter(|a| a.2).count()
    }

    fn read(s: Windows, uid: u32, name: String) -> Option<Child> {
        let [_, bits, n] = s.child(child::GET, uid, 0, 0).ok()?;
        let text = |r: [u64; 3]| {
            let mut raw = [0u8; 16];
            raw[..8].copy_from_slice(&r[1].to_le_bytes());
            raw[8..].copy_from_slice(&r[2].to_le_bytes());
            let n = raw.iter().position(|&b| b == 0).unwrap_or(16);
            String::from_utf8_lossy(&raw[..n]).into_owned()
        };
        let mut apps = Vec::new();
        for i in 0..n.min(64) {
            let id = s.child(child::APP, uid, i, 0).ok()?;
            let name = s.child(child::NAME, uid, i, 0).ok()?;
            apps.push((text(id), text(name), id[0] >> 8 & 1 != 0));
        }
        Some(Child { uid, name, bits, apps })
    }
}


/// The particles' speed range of its slider (percent), and the direction's: in steps of `Theme::DIRECTION_STEP`, up in the middle, clockwise to the right.
const SPEED_MIN: i32 = 0;
const SPEED_MAX: i32 = 250;
const STRENGTH_MIN: i32 = 10;
const SOFT_MAX: i32 = 200;
const SIZE_MIN: i32 = 25;
const SIZE_MAX: i32 = 600;
const TURN: i32 = 360 / Theme::DIRECTION_STEP;


/// What the charger is doing, in words.
fn charge_state(b: &Battery) -> &'static str {
    match () {
        _ if b.charging => "Charging",
        _ if b.full => "Full",
        _ if b.plugged => "Plugged in, not charging",
        _ => "On battery",
    }
}

/// The screen timeouts to choose from (seconds; 0: never), each with its name.
const TIMEOUTS: [(u16, &str); 7] = [(15, "15 seconds"), (30, "30 seconds"), (60, "1 minute"), (120, "2 minutes"), (300, "5 minutes"), (600, "10 minutes"), (0, "Never")];

/// Which of [`TIMEOUTS`] `s` is (else the first that is as long).
fn timeout_step(s: u16) -> usize {
    TIMEOUTS.iter().position(|t| t.0 == s || (s != 0 && t.0 >= s)).unwrap_or(TIMEOUTS.len() - 1)
}

/// `th` as the look slider under the finger would make it.
fn dragged(th: Theme, drag: Option<(Target, u8)>) -> Theme {
    match drag {
        Some((Target::HueA, v)) => Theme { color_a: with_hue(th.color_a, v), ..th },
        Some((Target::HueB, v)) => Theme { color_b: with_hue(th.color_b, v), ..th },
        Some((Target::LightA, v)) => Theme { color_a: Theme::color(Theme::hue_light(th.color_a).0, v), ..th },
        Some((Target::LightB, v)) => Theme { color_b: Theme::color(Theme::hue_light(th.color_b).0, v), ..th },
        Some((Target::Smooth, v)) => Theme { wall_smooth: v.min(100) / 2 * 2, ..th },
        Some((Target::Drift, v)) => Theme { wall_speed: drift_of(v), ..th },
        Some((Target::Direction, v)) => Theme { particle_direction: direction_of(v as i32), ..th },
        Some((Target::Speed, v)) => Theme { particle_speed: speed_of(v as i32), ..th },
        Some((Target::Strength, v)) => Theme { particle_opacity: (STRENGTH_MIN + v.min(100) as i32 * (100 - STRENGTH_MIN) / 100) as u8, ..th },
        Some((Target::Softness, v)) => Theme { particle_blur: (v.min(100) as i32 * SOFT_MAX / 100) as u8, ..th },
        Some((Target::Size, v)) => Theme { particle_size: size_of(v as i32), ..th },
        _ => th,
    }
}

/// The slider's middle is straight up; its ends are straight down, by way of the left and of the right.
fn direction_of(pct: i32) -> u8 {
    (((pct.clamp(0, 100) * TURN + 50) / 100 - TURN / 2).rem_euclid(TURN)) as u8
}

fn direction_pct(step: u8) -> u8 {
    ((step as i32 + TURN / 2) % TURN * 100 / TURN) as u8
}

fn direction_name(step: u8) -> &'static str {
    const NAMES: [&str; 8] = ["Up", "Up right", "Right", "Down right", "Down", "Down left", "Left", "Up left"];
    NAMES[((step as i32 * Theme::DIRECTION_STEP + 22) / 45 % 8) as usize]
}

fn speed_of(pct: i32) -> u8 {
    match SPEED_MIN + pct.clamp(0, 100) * (SPEED_MAX - SPEED_MIN) / 100 {
        0 => Theme::PARTICLES_STILL,
        v => v as u8,
    }
}

/// The percentage a look's `particle_speed` stands for.
fn speed_percent(v: u8) -> i32 {
    if v == Theme::PARTICLES_STILL {
        0
    } else {
        v as i32
    }
}

/// In the look's own steps.
fn size_of(pct: i32) -> u16 {
    let s = (SIZE_MIN + pct.clamp(0, 100) * (SIZE_MAX - SIZE_MIN) / 100) as u16;
    (s + Theme::SIZE_STEP / 2) / Theme::SIZE_STEP * Theme::SIZE_STEP
}

/// The wallpaper's speed a slider at `pct` stands for (percent, in steps of 10).
fn drift_of(pct: u8) -> u16 {
    (pct.min(100) as u16 * (Theme::WALL_SPEED_MAX / 10) + 50) / 100 * 10
}

/// `color` with the hue a hue slider at `pct` stands for.
fn with_hue(color: u16, pct: u8) -> u16 {
    Theme::color((pct.min(100) as u32 * 359 / 100) as u16, Theme::hue_light(color).1)
}

/// What can be touched.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Open(Page),
    /// The main page's row of who is logged in (it opens Users).
    Account,
    /// A zone of the Time zone page (its number).
    Zone(u16),
    /// Date & time: the "Set time automatically" switch; a slider of the time set by hand (hour, minute, day, month, year); and the button that sets it.
    TimeAuto,
    /// The rows that open the date and the time picker (a time set by hand).
    SetDate,
    SetClock,
    Brightness,
    Timeout,
    /// The system volume's slider (Sound).
    Volume,
    /// The Look page's two wallpaper colours: each a hue and a lightness slider.
    HueA,
    LightA,
    HueB,
    LightB,
    /// The Look page's sliders for how the wallpaper's colours run into each other, and how fast they drift.
    Smooth,
    Drift,
    /// Particles page: the particles' direction, speed, opacity, blur and size sliders.
    Direction,
    Speed,
    Strength,
    Softness,
    Size,
    /// The button that puts the whole look back.
    Reset,
    /// Particles page: particles on Magic.
    Particles,
    /// Accessibility & language.
    LargeText,
    Contrast,
    Language(Lang),
    /// Apps: the page of packages in internal storage; one of them; and installing it.
    InstallStorage,
    Package(u8),
    Install,
    /// A network of the Wi-Fi page's list (its index on the status page).
    Network(u8),
    Scan,
    /// Developer options: the "USB control" switch.
    UsbControl,
    UsbFiles,
    /// Developer options: keep the system log in files.
    Logs,
    /// Developer options: restart into fastboot (the first tap asks, the second does it).
    BootLoader,
    /// Developer options: restart (the first tap asks, the second does it).
    Restart,
    /// Developer options: switch off (the same two taps).
    ShutDown,
    /// Users: delete this account (the window service's own screen asks for the passphrase).
    DeleteAccount,
    /// Users: add a child's account; delete one (by its uid); sign out, to sign in as another.
    AddChild,
    DeleteChild(u8),
    /// Child accounts: one of them (its uid); on its page, a switch of `LIMITS` and one of its apps (the index).
    Child(u8),
    Limit(u8),
    ChildApp(u8),
    SwitchAccount,
    Disconnect,
    /// The Wi-Fi switch (the radio's use on or off).
    WifiSwitch,
    Field,
    Connect,
    /// A program of the Apps page (its index in the list), and a permission of its page (the index in `ctl::PERMISSIONS`).
    App(u8),
    Perm(u8),
    /// A permission the user is asked for (its consent index, `permissions::Permission`).
    Consent(u8),
    /// The app page's Uninstall button (the first tap asks, the second does it).
    Remove,
}

/// What the Wi-Fi page says the radio is doing.
fn wifi_line(s: &wp::Status) -> String {
    let joined = s.joined.and_then(|i| s.nets().get(i as usize)).map(|n| ssid_text(n.ssid())).unwrap_or_default();
    match s.state {
        WState::Off => String::from("Off"),
        WState::Starting => String::from("Starting the radio"),
        WState::Idle => String::from("Not connected"),
        WState::Scanning => String::from("Looking for networks"),
        WState::Connecting => format!("Connecting to {joined}"),
        WState::Connected => format!("Connected to {joined}"),
        WState::Broken => String::from("The radio could not be started"),
    }
}

/// Why the last connection failed, as a person reads it.
fn failure_line(f: Failure) -> &'static str {
    match f {
        Failure::None => "",
        Failure::NotFound => "Could not connect: the network was not found",
        Failure::Refused => "Could not connect: the network refused the phone",
        Failure::Handshake => "Could not connect: check the passphrase",
        Failure::Timeout => "Could not connect: no answer from the network",
        Failure::Unsupported => "Could not connect: the driver cannot join networks yet",
        Failure::BadPassphrase => "A passphrase has 8 to 63 characters",
        Failure::Driver => "Could not connect: the Wi-Fi driver failed",
    }
}

/// A network's name for the screen (a hidden or unreadable one says so).
fn ssid_text(b: &[u8]) -> String {
    match core::str::from_utf8(b) {
        Ok(t) if !t.is_empty() && t.bytes().all(|c| c >= 0x20) => String::from(t),
        _ => String::from("(hidden network)"),
    }
}

struct SettingsView {
    win: Rc<RefCell<Option<AppWindow>>>,
    sys: Option<Windows>,
    page: Page,
    /// The page's scrolling part, how far it is scrolled, and how high its content was last drawn.
    area: Rect,
    scroll: Scroll,
    end: i32,
    hits: Vec<(Rect, Target)>,
    pressed: Option<Target>,
    /// The screen's brightness, and the finger on its slider.
    bright: u8,
    /// How long the screen stays on untouched (seconds; 0: for ever).
    timeout: u16,
    /// The time comes from the network; until when (ticks) the page is drawn again after it was set by hand (the clock is set a moment later).
    time_auto: bool,
    settling: u64,
    /// The system volume (percent), as the audio service has it.
    volume: u8,
    /// A finger on a slider: its id, and which slider (the brightness, the volume, ...).
    sliding: Option<(u8, Target)>,
    /// Where the finger has a slider of the look (0 to 100). The look itself changes when the finger lifts (a wallpaper colour at once), as by
    /// several programs (a quarter of a second each), which a moving thumb would wait for.
    drag: Option<(Target, u8)>,
    users: Vec<User>,
    /// The administrator's view of the children: all of them for the list, and the one whose page shows.
    children: Vec<Child>,
    /// What the administrator has taken from this account: what cannot be done is not offered.
    limits: u64,
    child: Child,
    /// The data partition: (free, total) bytes.
    space: Option<(u64, u64)>,
    /// A line about what just happened (an error, mostly).
    said: String,
    /// What the pages show is to be read again (the app came to the front); and how often the users were asked for without an answer.
    stale: Rc<core::cell::Cell<bool>>,
    /// An app's page asked for from outside (see `Settings::want`).
    want: Rc<RefCell<Option<String>>>,
    tries: u32,
    /// The Storage page has been drawn without the number of apps: they are counted at the next frame.
    count_apps: bool,
    /// The Wi-Fi driver's pages (shared with the task that reads them), whether this machine has none, and the network being joined with its passphrase field.
    wifi: Rc<RefCell<Option<WifiLink>>>,
    /// The address the network service has for this device (DHCP over the Wi-Fi), while connected: asked about once a second.
    addr: Rc<RefCell<Option<String>>>,
    no_wifi: bool,
    join: Option<wp::Net>,
    field: TextField,
    /// The installed programs (id, name), the one whose permissions are shown, and its policy.
    apps_list: Vec<(String, String)>,
    /// The programs that ran when the Developer page was opened or pulled down: their place in `apps_list`, and how they were doing.
    running: Vec<(usize, ctl::State)>,
    /// The App page was opened from the Developer page: back goes there.
    from_developer: bool,
    /// What the last look through internal storage found (`None`: to be looked for), and the one shown.
    found: Option<Vec<ctl::StoragePackage>>,
    package: usize,
    /// The "USB control" switch, read on the Developer page (`None`: the machine has none).
    usb: Option<bool>,
    usb_files: Option<bool>,
    /// The system log is kept in files.
    logs: Option<bool>,
    app: usize,
    pol: Option<ctl::Policy>,
    /// Its answers to the permissions the user is asked for, and whether it is asked at all.
    consent: Option<([Option<ctl::Consent>; 7], bool)>,
    /// The Uninstall button was tapped once (the next tap does it).
    confirm_remove: bool,
    /// "Restart to fastboot" was tapped once.
    confirm_boot: bool,
    /// "Restart" was tapped once.
    confirm_restart: bool,
    /// "Shut down" was tapped once.
    confirm_off: bool,
    /// The battery as last asked.
    battery: Rc<RefCell<Option<Battery>>>,
}

impl SettingsView {
    fn hit(&self, x: i32, y: i32) -> Option<Target> {
        self.hits.iter().find(|(r, _)| r.contains(x + self.area.x, y)).map(|&(_, t)| t)
    }

    /// A finger at (x, y) of the window, in the content's coordinates (as the hits are kept), if it is on the scrolling part.
    fn content_at(&self, x: i32, y: i32) -> Option<(i32, i32)> {
        self.area.contains(x, y).then(|| (x - self.area.x, y - self.area.y + self.scroll.offset()))
    }

    fn redraw(&self) {
        if let Some(w) = self.win.borrow().as_ref() {
            w.invalidate();
        }
    }

    /// What a page shows is read again when it is opened.
    fn open(&mut self, p: Page) {
        self.show(p, app::Transition::Forward);
    }

    /// The page this one was opened from: it comes in from the other side.
    fn return_to(&mut self, p: Page) {
        self.show(p, app::Transition::Back);
    }

    fn show(&mut self, p: Page, how: app::Transition) {
        if let Some(w) = self.win.borrow().as_ref() {
            w.transition(how);
        }
        self.page = p;
        if matches!(p, Page::Apps | Page::App) {
            self.limits = ctl::limits();
        }
        if p == Page::Children {
            self.read_children();
        }
        self.confirm_remove = false;
        self.confirm_boot = false;
        self.confirm_restart = false;
        self.confirm_off = false;
        self.scroll = Scroll::new();
        self.end = 0;
        self.said.clear();
        self.refresh();
    }

    /// Switch one permission of the app on screen (its stored policy changes; the manager applies it from the app's next start).
    fn toggle(&mut self, i: usize) {
        self.confirm_remove = false;
        let (Some(p), Some((id, _))) = (self.pol, self.apps_list.get(self.app)) else { return };
        let bit = ctl::PERMISSIONS[i].0;
        if !ctl::set_policy(id, p.off ^ bit) {
            self.said = String::from("The change was not accepted");
        }
        self.pol = ctl::policy(id);
    }

    /// The package page's Install button: the manager checks the file again and installs it.
    fn install(&mut self) {
        let Some(p) = self.found.as_ref().and_then(|l| l.get(self.package)).cloned() else { return };
        let status = ctl::install_from_storage(self.package);
        println!("[settings] install {} from storage: {status}", p.id);
        self.found = None;
        if status == 0 {
            self.apps_list.clear();
            self.return_to(Page::Apps);
            self.said = format!("{} was installed", p.name);
        } else {
            self.return_to(Page::Install);
            self.said = String::from(ctl::install_refusal(status));
        }
    }

    /// The app page's Uninstall button: the first tap asks, the second removes the app and its data.
    fn remove(&mut self) {
        let Some((id, name)) = self.apps_list.get(self.app).cloned() else { return };
        if !self.confirm_remove {
            self.confirm_remove = true;
            return;
        }
        self.confirm_remove = false;
        if self.pol.is_some_and(|p| p.running) {
            self.said = String::from("Close the app first (in recents), then try again");
            return;
        }
        if ctl::uninstall(&id) {
            println!("[settings] uninstalled {id}");
            self.apps_list.clear();
            self.return_to(Page::Apps);
            self.said = alloc::format!("{name} was removed");
        } else {
            self.said = String::from("The app could not be removed");
        }
    }

    /// Allow one asked-for permission of the app on screen, or take it back (a running app that gets or loses the camera, photos or the network starts again).
    fn toggle_consent(&mut self, k: usize) {
        self.confirm_remove = false;
        let Some((id, _)) = self.apps_list.get(self.app) else { return };
        let on = self.consent.is_some_and(|c| c.0[k] == Some(ctl::Consent::Allowed));
        if !ctl::set_consent(id, k, !on) {
            self.said = String::from("The change was not accepted");
        }
        self.consent = ctl::consents(id);
    }

    fn refresh(&mut self) {
        if self.page == Page::Developer {
            if self.apps_list.is_empty() {
                self.apps_list = ctl::installed();
            }
            self.running = self.apps_list.iter().enumerate().filter_map(|(i, (id, _))| ctl::state(id).filter(|s| s.running).map(|s| (i, s))).collect();
        }
        if matches!(self.page, Page::Apps | Page::App) {
            if self.apps_list.is_empty() {
                self.apps_list = ctl::installed();
            }
            self.pol = self.apps_list.get(self.app).and_then(|(id, _)| ctl::policy(id));
            self.consent = self.apps_list.get(self.app).and_then(|(id, _)| ctl::consents(id));
        }
        if self.page == Page::Install && self.found.is_none() {
            self.found = ctl::storage_packages();
        }
        if self.sliding.is_none() {
            if let Some(v) = audio::master_volume() {
                self.volume = v.min(100) as u8;
            }
        }
        if self.sys.is_none() {
            self.sys = connect();
        }
        if let Some(s) = self.sys {
            if let Ok(b) = s.brightness(None) {
                self.bright = b;
            }
            if let Ok(t) = s.screen_timeout(None) {
                self.timeout = t;
            }
            if matches!(self.page, Page::Time) {
                self.time_auto = s.time_auto(None).unwrap_or(true);
            }
            if self.page == Page::Developer {
                self.usb = s.usb_control(None).unwrap_or(None);
                self.usb_files = s.usb_files(None).unwrap_or(None);
                self.logs = s.keep_logs(None).unwrap_or(None);
            }
            if self.wifi.borrow().is_none() && !self.no_wifi {
                match WifiLink::open(s) {
                    Ok(l) => {
                        println!("[settings] the Wi-Fi driver's pages are mapped");
                        *self.wifi.borrow_mut() = Some(l);
                    }
                    Err(absent) => self.no_wifi = absent,
                }
            }
            match s.users() {
                Ok(u) => self.users = u,
                Err(e) if self.tries == 1 || self.tries == 299 => println!("[settings] the users could not be read ({e:?})"),
                Err(_) => {}
            }
        }
        if matches!(self.page, Page::Apps | Page::App) {
            self.limits = ctl::limits();
        }
        if matches!(self.page, Page::Children | Page::Child) {
            self.read_children();
        }
        self.space = fs::Fs::open().ok().and_then(|f| f.space().ok());
        if let Some(b) = self.sys.and_then(|s| s.battery().ok()) {
            *self.battery.borrow_mut() = b;
        }
    }

    /// `done`: the finger left the slider (SystemUI is told then, and keeps it).
    fn set_brightness(&mut self, p: u8, done: bool) {
        if p == self.bright && !done {
            return;
        }
        self.bright = p;
        if let Some(s) = self.sys {
            if s.set_brightness(p, done).is_err() {
                self.said = String::from("The brightness could not be changed");
            }
        }
    }

    /// The screen timeout from its slider: the nearest of [`TIMEOUTS`].
    fn set_timeout(&mut self, pct: u8) {
        let s = TIMEOUTS[(pct.min(100) as usize * (TIMEOUTS.len() - 1) + 50) / 100].0;
        if s == self.timeout {
            return;
        }
        self.timeout = s;
        if let Some(sys) = self.sys {
            if sys.screen_timeout(Some(s)).is_err() {
                self.said = String::from("The screen timeout could not be changed");
            }
        }
    }

    /// Set the clock to this date and time of the chosen zone.
    fn set_clock(&mut self, (y, m, d): (i64, u32, u32), (hh, mm): (u32, u32)) {
        let Some(s) = self.sys else { return };
        let utc = metallium_window::clock::from_local(y, m, d, hh, mm);
        match s.set_time(utc.max(0) as u64) {
            // (the clock is set a moment after the answer: the page shows it as it comes)
            Ok(()) => self.settling = ticks() + 100,
            Err(_) => self.said = String::from("The time could not be set"),
        }
    }

    /// The system volume from its slider (the audio service keeps it; a program that cannot reach the service just sees it not change).
    fn set_volume(&mut self, p: u8) {
        if p == self.volume {
            return;
        }
        self.volume = p;
        if !audio::set_master_volume(p as u32) {
            self.said = String::from("The volume could not be changed");
        }
    }

    /// A slider of the look at `pct` (0 to 100): while the finger is down only the page follows it, and the look changes when it lifts. A wallpaper colour
    /// changes as the finger moves (no app draws with it, and the wallpaper is what one wants to see).
    fn set_look(&mut self, which: Target, pct: u8, done: bool) {
        let live = matches!(which, Target::HueA | Target::HueB | Target::LightA | Target::LightB | Target::Smooth | Target::Drift);
        if !done && !live {
            self.drag = Some((which, pct));
            self.redraw();
            return;
        }
        self.drag = (!done).then_some((which, pct));
        let Some(s) = self.sys else { return };
        let now = s.theme().unwrap_or_default();
        let new = dragged(now, Some((which, pct)));
        if new != now {
            if s.set_theme(&new).is_err() {
                self.said = String::from("The look could not be changed");
            } else {
                if done {
                    println!("[settings] look: wallpaper colours {:06x} and {:06x}, smoothness {}, speed {}", Theme::rgb(new.color_a), Theme::rgb(new.color_b), new.wall_smooth, new.wall_speed);
                }
            }
        }
        self.redraw();
    }

    /// The whole look back to the system's own: wallpaper's colours, glass and particles (the home screen's choices stay).
    fn reset_look(&mut self) {
        let Some(s) = self.sys else { return };
        let now = s.theme().unwrap_or_default();
        if s.set_theme(&Theme { flags: now.flags, lang: now.lang, ..Theme::default() }).is_err() {
            self.said = String::from("The look could not be changed");
        } else {
            println!("[settings] the look is back to the system's own");
        }
        self.redraw();
    }

    fn wifi_send(&mut self, c: wp::Command) {
        println!("[settings] Wi-Fi: command {:?}", c.op);
        match self.wifi.borrow_mut().as_mut() {
            Some(l) => l.send(c),
            None => self.said = String::from("No Wi-Fi on this device"),
        }
    }

    /// Join the network of the Join page with the passphrase typed (the field is emptied at once: the passphrase goes to the driver's page only).
    fn connect(&mut self) {
        let Some(n) = self.join else { return };
        let pass = String::from(self.field.text());
        self.field.clear();
        self.field.blur();
        if n.protected && !(8..=64).contains(&pass.len()) {
            self.said = String::from("A passphrase has 8 to 63 characters");
            return;
        }
        match wp::Command::connect(0, n.ssid(), n.bssid, pass.as_bytes()) {
            Some(c) => {
                println!("[settings] Wi-Fi: connecting to a network on channel {}", n.channel);
                self.wifi_send(c);
                self.join = None;
                self.return_to(Page::Wifi);
            }
            None => self.said = String::from("That network cannot be joined"),
        }
    }

    /// Read the children and what each may do.
    fn read_children(&mut self) {
        let Some(s) = self.sys else { return };
        if let Ok(u) = s.users() {
            self.users = u;
        }
        self.children = self.users.iter().filter(|u| u.child).filter_map(|u| Child::read(s, u.uid, u.shown_name())).collect();
    }

    /// Change what the child of the page may do, and show what is now kept.
    fn change_child(&mut self, what: u8, a: u64, b: u64) {
        let Some(s) = self.sys else { return };
        if s.child(what, self.child.uid, a, b).is_err() {
            self.said = String::from("It could not be saved");
        }
        if let Some(c) = Child::read(s, self.child.uid, self.child.name.clone()) {
            self.child = c;
        }
    }

    /// The summary under a section on the main page.
    fn summary(&self, p: Page) -> String {
        match p {
            Page::Wifi => match self.wifi.borrow().as_ref() {
                Some(l) => wifi_line(&l.now),
                None if self.no_wifi => String::from("No Wi-Fi on this device"),
                None => String::from("Not available"),
            },
            Page::Display => format!("Brightness {} %", self.bright),
            Page::Look => String::from("Wallpaper, particles"),
            Page::Access => String::from("Larger text, contrast, language"),
            Page::Sound => format!("Volume {} %", self.volume),
            Page::Bluetooth => String::from(NOT_YET),
            Page::Battery => (*self.battery.borrow()).map_or(String::from("Not available"), |b| format!("{} %, {}", b.percent, charge_state(&b).to_lowercase())),
            Page::Storage => self.space.map_or(String::from("Not available"), |(free, total)| format!("{} free of {}", bytes(free), bytes(total))),
            Page::Users => match self.users.len() {
                0 => String::from("Not available"),
                1 => String::from("1 user"),
                n => format!("{n} users"),
            },
            Page::Children => match self.users.iter().filter(|u| u.child).count() {
                0 => String::from("None yet"),
                1 => String::from("1 child"),
                n => format!("{n} children"),
            },
            Page::Child => String::new(),
            Page::Time => clock().map_or(String::from("Not set"), |(d, t)| format!("{t}, {d}")),
            Page::About => String::from("MetalliumOS"),
            Page::Developer => String::from("Running programs"),
            Page::Apps => String::from("Permissions"),
            Page::Main | Page::Zone | Page::WifiJoin | Page::Wallpaper | Page::Particles | Page::App | Page::Install | Page::Package => String::new(),
        }
    }
}

/// Bytes as a person reads them.
fn bytes(n: u64) -> String {
    const K: u64 = 1024;
    if n >= K * K * K {
        format!("{}.{} GB", n / (K * K * K), n % (K * K * K) * 10 / (K * K * K))
    } else if n >= K * K {
        format!("{} MB", n / (K * K))
    } else {
        format!("{} KB", n / K)
    }
}

/// The pickers' tags.
const PICK_DATE: u32 = 1;
const PICK_TIME: u32 = 2;

/// The date and the time in the chosen zone, if the machine knows them.
fn clock() -> Option<(String, String)> {
    let s = metallium_window::clock::local(SystemTime::now()?.unix_secs() as i64);
    let ((hh, mm), (y, m, d, _)) = metallium_window::clock::civil(s);
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    Some((format!("{d} {} {y}", MONTHS[(m as usize - 1) % 12]), format!("{hh:02}:{mm:02}")))
}

/// Now, for how far a zone is from UTC (summer time or not).
fn utc_now() -> i64 {
    SystemTime::now().map_or(0, |t| t.unix_secs() as i64)
}

/// Now in the chosen zone, as (year, month, day) and (hour, minute): where a picker starts. Noon on 1 January 2027 where the clock shows nothing.
fn date_and_time() -> ((i64, u32, u32), (u32, u32)) {
    let t = utc_now();
    if t == 0 {
        return ((2027, 1, 1), (12, 0));
    }
    let ((hh, mm), (y, m, d, _)) = metallium_window::clock::civil(metallium_window::clock::local(t));
    ((y, m, d), (hh as u32, mm as u32))
}

/// What the machine says of itself: (processors, memory pages, free pages, ticks a second).
fn machine() -> (u64, u64, u64, u64) {
    let r = svc(21 /* SYSINFO */, 0, 0, 0, 0, 0);
    (r[4], r[2], r[3], r[5].max(1))
}

fn line_h(face: FaceId) -> i32 {
    ui::measure(face, "Ag").1
}

impl View for SettingsView {
    fn refresh(&mut self) {
        // (pulled down: the list of apps is read again too)
        if matches!(self.page, Page::Apps | Page::Storage | Page::Developer) {
            self.apps_list.clear();
        }
        if self.page == Page::Install {
            self.found = None;
        }
        SettingsView::refresh(self);
    }

    fn picked(&mut self, _tag: u32, value: app::Picked) {
        // (a picked date keeps the time of day; a picked time keeps the date)
        let (date, time) = date_and_time();
        match value {
            app::Picked::Date { year, month, day } => self.set_clock((year as i64, month, day), time),
            app::Picked::Time { hour, minute } => self.set_clock(date, (hour, minute)),
            _ => {}
        }
    }

    fn draw(&mut self, f: &mut Frame) {
        // (an app's page asked for from outside: opened before anything is drawn; back from it is the list of apps)
        let mut wanted = self.want.borrow_mut().take();
        // (a radio's page, from its quick action held down)
        if let Some(p) = match wanted.as_deref() {
            Some("page:wifi") => Some(Page::Wifi),
            Some("page:bluetooth") => Some(Page::Bluetooth),
            _ => None,
        } {
            wanted = None;
            if self.page != p {
                self.open(p);
                if let Some(w) = self.win.borrow().as_ref() {
                    w.transition(app::Transition::Fade);
                }
            }
        }
        if let Some(id) = wanted {
            self.apps_list = ctl::installed();
            if let Some(i) = self.apps_list.iter().position(|a| a.0 == id) {
                self.app = i;
                self.open(Page::App);
                // (it was asked for from the home screen: no page here to move on from, so it fades in)
                if let Some(w) = self.win.borrow().as_ref() {
                    w.transition(app::Transition::Fade);
                }
            }
        }
        // (a child deleted: its page is over)
        if self.page == Page::Child && !self.users.is_empty() && !self.users.iter().any(|u| u.child && u.uid == self.child.uid) {
            self.return_to(Page::Children);
        }
        let c = f.content();
        let title = match (self.page, self.join) {
            (Page::WifiJoin, Some(n)) => ssid_text(n.ssid()),
            (Page::Child, _) => self.child.name.clone(),
            (Page::App, _) => self.apps_list.get(self.app).map_or(String::from("App"), |a| a.1.clone()),
            _ => String::from(self.page.title()),
        };
        let top = f.title(&title);
        let m = f.margin();
        let safe = f.safe();
        let mut top = top;
        // The Look page's preview is a fixed band under the title (it stays in view while a slider below is dragged): home's first tiles in small, 70% across.
        if self.page == Page::Look {
            let pw = c.w * 70 / 100;
            let gap = (pw / 90).max(3);
            let small = (pw - 3 * gap) / 4;
            let medium = 2 * small + gap;
            let (x, y) = (c.x + (c.w - pw) / 2, top + m / 2);
            let tiles = [(Rect::new(x, y, medium, medium), "A", true), (Rect::new(x + medium + gap, y, small, small), "B", false), (Rect::new(x + medium + gap + small + gap, y, small, small), "C", false), (Rect::new(x + medium + gap, y + small + gap, small, small), "D", false), (Rect::new(x + medium + gap + small + gap, y + small + gap, small, small), "E", false)];
            for (r, letter, big) in tiles {
                // (as home's tiles are: the wallpaper itself and its particles, not a picture of them)
                f.magic_tile(r);
                let face = if big { FaceId::Large } else { FaceId::Body };
                let b = ui::bounds(face, letter);
                f.text(r.x + (r.w - b.w) / 2 - b.x, r.y + (r.h - b.h) / 2 - b.y, face, Ink::Primary, letter);
            }
            top = y + medium + m;
        }
        // Wallpaper and Particles have one there too: a wide piece with the whole of Magic on it
        if matches!(self.page, Page::Wallpaper | Page::Particles) {
            let r = Rect::new(c.x, top + m / 2, c.w, c.w / 2);
            f.magic_tile(r);
            top = r.y + r.h + m;
        }
        self.area = Rect::new(c.x, top, c.w, (safe.y + safe.h - top).max(0));
        let area = self.area;
        let (w, th) = (area.w, *f.theme());
        let row_h = f.row_height();
        // (where a row's text starts: headings and notes line up with it)
        let pad = (row_h / 5).max(12);
        // (the role is given a moment after the app starts, and the users may have changed meanwhile: read again until there is an answer, and when asked)
        if self.stale.replace(false) || ((self.users.is_empty() || (self.wifi.borrow().is_none() && !self.no_wifi)) && self.tries < 300) {
            self.tries += 1;
            self.refresh();
        }
        let pressed = self.pressed;
        let mut hits = Vec::new();
        let mut scroll = self.scroll;
        let mut end = 0;
        let page = self.page;
        let summaries: Vec<String> = SECTIONS.iter().map(|&p| self.summary(p)).collect();
        // (the list of apps is asked for once, after the page that shows their number has been drawn: it takes a moment)
        if self.page == Page::Storage && self.apps_list.is_empty() {
            if core::mem::replace(&mut self.count_apps, true) {
                self.apps_list = ctl::installed();
                self.count_apps = false;
            }
        }
        let apps = (!self.apps_list.is_empty()).then_some(self.apps_list.len());
        let usb = self.usb;
        let usb_files = self.usb_files;
        let logs = self.logs;
        let confirm_boot = self.confirm_boot;
        let confirm_restart = self.confirm_restart;
        let confirm_off = self.confirm_off;
        let running: Vec<(usize, String, ctl::State)> = self.running.iter().filter_map(|&(i, s)| self.apps_list.get(i).map(|a| (i, a.1.clone(), s))).collect();
        let limits = self.limits;
        let (children, shown_child) = (self.children.clone(), self.child.clone());
        let (bright, volume, users, space, said) = (self.bright, self.volume, self.users.clone(), self.space, self.said.clone());
        let drag = self.drag;
        let power = *self.battery.borrow();
        let wifi = self.wifi.borrow().as_ref().map(|l| l.now);
        let addr = self.addr.borrow().clone();
        let no_wifi = self.no_wifi;
        let field = self.field.clone();
        let join = self.join;
        let (apps_list, pol, consent) = (self.apps_list.clone(), self.pol, self.consent);
        let (found, package) = (self.found.clone(), self.package);
        let time_auto = self.time_auto;
        let sum = |p: Page| SECTIONS.iter().position(|&s| s == p).map_or("", |i| summaries[i].as_str());
        let (th_h, body_h) = (line_h(FaceId::Title), line_h(FaceId::Body));
        f.scrolled(area, &mut scroll, self.end.max(1), |f, top| {
            let x = area.x;
            let mut y = 0;
            let at = |r: Rect| Rect::new(r.x, top + r.y, r.w, r.h);
            let look = RowLook::default();
            let opens = RowLook { chevron: true, ..look };
            // (a row with one line of text)
            let line = row_h * 3 / 4;
            // a value: its name at the left, the value at the right, a thin line under it
            let info = |f: &mut Frame, y: &mut i32, title: &str, value: &str| {
                f.list_row(at(Rect::new(x, *y, w, line)), None, title, "", value, RowLook { divider: true, ..look }, false);
                *y += line;
            };
            // a group's heading, with room above it unless it starts the page
            let group = |f: &mut Frame, y: &mut i32, name: &str| {
                if *y > 0 {
                    *y += m;
                }
                *y += f.heading(x + pad, top + *y, name) + m / 2;
            };
            // what has nothing behind it yet: at the page's end under a heading that says so, dimmed
            let later = |f: &mut Frame, y: &mut i32, names: &[&str]| {
                group(f, y, NOT_YET);
                for n in names {
                    f.list_row(at(Rect::new(x, *y, w, line)), None, n, "", "", RowLook { dim: true, ..look }, false);
                    *y += line;
                }
            };
            // a slider: what it sets and its value on a line, the slider under it
            let slide = |f: &mut Frame, y: &mut i32, hits: &mut Vec<(Rect, Target)>, name: &str, value: &str, pos: u8, t: Target| {
                f.text(x + pad, top + *y, FaceId::Title, Ink::Primary, name);
                f.text_right(x + w - pad, top + *y + (th_h - body_h) * 2 / 3, FaceId::Body, Ink::Secondary, value);
                *y += th_h + m / 2;
                let r = Rect::new(x + pad, *y, w - 2 * pad, row_h / 2);
                f.slider(at(r), pos);
                hits.push((r.inflate(16), t));
                *y += r.h + m;
            };
            // (buttons and bars line up with the rows' text)
            let (bx, bw, bh) = (x + pad, w - 2 * pad, row_h * 3 / 4);
            let note = |f: &mut Frame, y: &mut i32, face: FaceId, ink: Ink, s: &str| {
                f.text(x + pad, top + *y, face, ink, s);
                *y += line_h(face) + m / 2;
            };
            match page {
                Page::Main => {
                    // who is logged in: the way to the Users page
                    if let Some(u) = users.iter().find(|u| u.you) {
                        let r = Rect::new(x, y, w, row_h);
                        let role = if u.first() { "This phone's owner" } else if u.admin { "Administrator" } else if u.child { "Child" } else { "User" };
                        f.list_row(at(r), Some(Icon::Letter), &u.shown_name(), role, "", opens, pressed == Some(Target::Account));
                        hits.push((r, Target::Account));
                        y += row_h;
                    }
                    for (name, pages) in GROUPS {
                        group(f, &mut y, name);
                        // (Developer options, with USB control, is not a child's)
                        let child = users.iter().any(|u| u.you && u.child);
                        let admin = users.iter().any(|u| u.you && u.admin);
                        for &p in pages.iter().filter(|&&p| !(child && p == Page::Developer) && (admin || p != Page::Children)) {
                            let r = Rect::new(x, y, w, row_h);
                            f.list_row(at(r), Some(p.icon()), p.title(), sum(p), "", opens, pressed == Some(Target::Open(p)));
                            hits.push((r, Target::Open(p)));
                            y += row_h;
                        }
                    }
                }
                Page::Wifi => match wifi {
                    None => {
                        let why = if no_wifi { "No Wi-Fi on this device" } else { "Not available" };
                        f.switch_row(at(Rect::new(x, y, w, row_h)), "Wi-Fi", why, false, false, false);
                        y += row_h;
                    }
                    Some(st) => {
                        let on = !matches!(st.state, WState::Off | WState::Broken);
                        // (not while the radio starts or when it is broken: there is nothing to turn)
                        let usable = !matches!(st.state, WState::Starting | WState::Broken);
                        let r = Rect::new(x, y, w, row_h);
                        f.switch_row(at(r), "Wi-Fi", &wifi_line(&st), on, usable, pressed == Some(Target::WifiSwitch));
                        if usable {
                            hits.push((r, Target::WifiSwitch));
                        }
                        y += row_h + m / 2;
                        if st.state == WState::Off {
                            note(f, &mut y, FaceId::Body, Ink::Dim, "Turn Wi-Fi on to look for networks");
                        } else {
                            let failed = failure_line(st.failure);
                            if !failed.is_empty() && st.state == WState::Idle {
                                note(f, &mut y, FaceId::Body, Ink::Secondary, failed);
                            }
                            let network = |f: &mut Frame, y: &mut i32, hits: &mut Vec<(Rect, Target)>, i: usize, what: &str| {
                                let n = st.nets()[i];
                                let r = Rect::new(x, *y, w, row_h);
                                f.list_row(at(r), Some(Icon::Wifi(signal_level(n.signal as i32))), &ssid_text(n.ssid()), what, "", RowLook { plain: true, chevron: true, ..look }, pressed == Some(Target::Network(i as u8)));
                                hits.push((r, Target::Network(i as u8)));
                                *y += row_h;
                            };
                            // the one joined (or being joined), with what to do about it
                            let joined = st.joined.map(|i| i as usize).filter(|&i| i < st.nets().len() && matches!(st.state, WState::Connected | WState::Connecting));
                            if let Some(i) = joined {
                                group(f, &mut y, "Current network");
                                let what = match (st.state, &addr) {
                                    (WState::Connected, Some(a)) => format!("Connected, IP address {a}"),
                                    (WState::Connected, None) => String::from("Connected, getting an IP address"),
                                    _ => String::from("Connecting"),
                                };
                                network(f, &mut y, &mut hits, i, &what);
                                // (an open network: nothing is encrypted, and a guest network may block everything until a sign-in page is used, which this phone cannot show)
                                if !st.nets()[i].protected {
                                    y += m / 2;
                                    note(f, &mut y, FaceId::Caption, Ink::Secondary, "Open network: not encrypted; guest networks may block the internet.");
                                }
                                y += m / 2;
                                let r = Rect::new(bx, y, bw, bh);
                                f.button(at(r), Tone::Control, "Disconnect and forget", pressed == Some(Target::Disconnect));
                                hits.push((r, Target::Disconnect));
                                y += bh;
                            }
                            group(f, &mut y, "Networks");
                            // (the strongest first)
                            let mut order: Vec<usize> = (0..st.nets().len()).filter(|&i| Some(i) != joined).collect();
                            order.sort_by_key(|&i| -(st.nets()[i].signal as i32));
                            for &i in &order {
                                network(f, &mut y, &mut hits, i, if st.nets()[i].protected { "Secured" } else { "Open" });
                            }
                            if order.is_empty() {
                                let none = if st.state == WState::Scanning || st.state == WState::Starting { "Looking for networks" } else if joined.is_some() { "No other networks heard" } else { "No networks heard" };
                                note(f, &mut y, FaceId::Body, Ink::Dim, none);
                            }
                            y += m;
                            let r = Rect::new(bx, y, bw, bh);
                            f.button(at(r), Tone::Control, "Scan again", pressed == Some(Target::Scan));
                            hits.push((r, Target::Scan));
                            y += bh;
                        }
                    }
                },
                Page::WifiJoin => {
                    let secured = join.is_some_and(|n| n.protected);
                    if secured {
                        let r = Rect::new(bx, y, bw, bh);
                        f.text_field(at(r), &field, "Passphrase");
                        hits.push((r, Target::Field));
                        y += r.h + m / 2;
                    }
                    let r = Rect::new(bx, y, bw, bh);
                    f.button(at(r), Tone::Accent, "Connect", pressed == Some(Target::Connect));
                    hits.push((r, Target::Connect));
                    y += r.h + m;
                    if let Some(n) = join {
                        group(f, &mut y, "This network");
                        info(f, &mut y, "Security", if secured { "WPA2" } else { "None" });
                        info(f, &mut y, "Signal", &format!("{} dBm", n.signal));
                        info(f, &mut y, "Channel", &format!("{}", n.channel));
                        if !secured {
                            y += m;
                            for l in ["This network has no password: others nearby", "can read what the phone sends. Sign-in pages", "(guest networks) are not supported."] {
                                f.text(x + pad, top + y, FaceId::Caption, Ink::Secondary, l);
                                y += line_h(FaceId::Caption) + 4;
                            }
                        }
                    }
                }
                Page::Display => {
                    slide(f, &mut y, &mut hits, "Brightness", &format!("{bright} %"), bright, Target::Brightness);
                    let at_step = timeout_step(self.timeout);
                    slide(f, &mut y, &mut hits, "Screen timeout", TIMEOUTS[at_step].1, (at_step * 100 / (TIMEOUTS.len() - 1)) as u8, Target::Timeout);
                    later(f, &mut y, &["Text size"]);
                }
                Page::Look => {
                    let r = Rect::new(x, y, w, line);
                    f.list_row(at(r), None, "Wallpaper", "", "Colours and movement", opens, pressed == Some(Target::Open(Page::Wallpaper)));
                    hits.push((r, Target::Open(Page::Wallpaper)));
                    y += r.h;
                    let r = Rect::new(x, y, w, line);
                    f.list_row(at(r), None, "Particles", "", "Particles and Magic", opens, pressed == Some(Target::Open(Page::Particles)));
                    hits.push((r, Target::Open(Page::Particles)));
                    y += r.h;
                    y += m;
                    let r = Rect::new(bx, y, bw, bh);
                    f.button(at(r), Tone::Control, "Reset look to defaults", pressed == Some(Target::Reset));
                    hits.push((r, Target::Reset));
                    y += r.h;
                }
                Page::Wallpaper => {
                    let shown = dragged(self.sys.and_then(|s| s.theme().ok()).unwrap_or(th), drag);
                    for (name, color, hue, light) in [("First colour", shown.color_a, Target::HueA, Target::LightA), ("Second colour", shown.color_b, Target::HueB, Target::LightB)] {
                        let (h, l) = Theme::hue_light(color);
                        f.text(x + pad, top + y, FaceId::Title, Ink::Primary, name);
                        let side = th_h;
                        f.swatch(at(Rect::new(x + w - pad - side, y, side, side)), Theme::rgb(color), false);
                        y += th_h + m / 2;
                        let r = Rect::new(x + pad, y, w - 2 * pad, row_h / 2);
                        f.hue_slider(at(r), (h as u32 * 100 / 359) as u8);
                        hits.push((r.inflate(16), hue));
                        y += r.h + m / 2;
                        slide(f, &mut y, &mut hits, "Lightness", &format!("{l} %"), l, light);
                    }
                    slide(f, &mut y, &mut hits, "Smoothness", &format!("{} %", shown.wall_smooth), shown.wall_smooth, Target::Smooth);
                    let speed = if shown.wall_speed == 0 { String::from("Still") } else { format!("{} %", shown.wall_speed) };
                    slide(f, &mut y, &mut hits, "Speed", &speed, (shown.wall_speed as u32 * 100 / Theme::WALL_SPEED_MAX as u32) as u8, Target::Drift);
                }
                Page::Access => {
                    for (title, summary, flag, target) in [("Larger text", "Bigger words everywhere", Theme::LARGE_TEXT, Target::LargeText), ("High contrast", "Full white text, one strong colour, nothing moving", Theme::HIGH_CONTRAST, Target::Contrast)] {
                        let r = Rect::new(x, y, w, row_h);
                        f.switch_row(at(r), title, summary, th.flags & flag != 0, true, pressed == Some(target));
                        hits.push((r, target));
                        y += r.h;
                    }
                    group(f, &mut y, "Language");
                    for lang in Lang::ALL {
                        let r = Rect::new(x, y, w, line);
                        f.radio(at(r), lang.name(), th.lang == lang as u8, true, pressed == Some(Target::Language(lang)));
                        hits.push((r, Target::Language(lang)));
                        y += r.h;
                    }
                    f.text(x + pad, top + y + m / 2, FaceId::Caption, Ink::Dim, "The keyboard, questions, menus and dates. Apps are in English.");
                    y += th_h + m;
                }
                Page::Particles => {
                    let shown = dragged(th, drag);
                    let r = Rect::new(x, y, w, row_h);
                    f.switch_row(at(r), "Particles", "Light drifting up through Magic", th.particles(), true, pressed == Some(Target::Particles));
                    hits.push((r, Target::Particles));
                    y += r.h;
                    if th.particles() {
                        slide(f, &mut y, &mut hits, "Particle direction", direction_name(shown.particle_direction), direction_pct(shown.particle_direction), Target::Direction);
                        slide(f, &mut y, &mut hits, "Particle speed", &format!("{} %", speed_percent(shown.particle_speed)), ((speed_percent(shown.particle_speed) - SPEED_MIN) * 100 / (SPEED_MAX - SPEED_MIN)).clamp(0, 100) as u8, Target::Speed);
                        slide(f, &mut y, &mut hits, "Particle opacity", &format!("{} %", shown.particle_opacity), ((shown.particle_opacity as i32 - STRENGTH_MIN) * 100 / (100 - STRENGTH_MIN)).clamp(0, 100) as u8, Target::Strength);
                        slide(f, &mut y, &mut hits, "Particle blur", &format!("{} %", shown.particle_blur), (shown.particle_blur as i32 * 100 / SOFT_MAX).clamp(0, 100) as u8, Target::Softness);
                        slide(f, &mut y, &mut hits, "Particle size", &format!("{} %", shown.particle_size), ((shown.particle_size as i32 - SIZE_MIN) * 100 / (SIZE_MAX - SIZE_MIN)).clamp(0, 100) as u8, Target::Size);
                    }
                }
                Page::Sound => {
                    slide(f, &mut y, &mut hits, "Volume", &format!("{volume} %"), volume, Target::Volume);
                    later(f, &mut y, &["Ringtone", "Vibrate on touch"]);
                }
                Page::Bluetooth => {
                    f.switch_row(at(Rect::new(x, y, w, row_h)), "Bluetooth", NOT_YET, false, false, false);
                    y += row_h;
                }
                Page::Battery => {
                    match power {
                        Some(b) => {
                            y += f.hero(x + pad, top + y, &format!("{} %", b.percent), charge_state(&b)) + m;
                            f.progress(at(Rect::new(bx, y, bw, 16)), b.percent as u32 * 10);
                            y += 16 + m;
                            group(f, &mut y, "Details");
                            info(f, &mut y, "Voltage", &format!("{}.{:02} V", b.millivolts / 1000, b.millivolts % 1000 / 10));
                            info(f, &mut y, "Current", &format!("{} mA", b.milliamps));
                            info(f, &mut y, "Temperature", &format!("{}.{} C", b.temperature / 10, (b.temperature % 10).abs()));
                        }
                        None => info(f, &mut y, "Charge", "Not available"),
                    }
                    later(f, &mut y, &["Battery saver"]);
                }
                Page::Storage => {
                    match space {
                        Some((free, total)) => {
                            let used = total.saturating_sub(free);
                            y += f.hero(x + pad, top + y, &bytes(used), &format!("used of {}", bytes(total))) + m;
                            f.progress(at(Rect::new(bx, y, bw, 16)), (used * 1000 / total.max(1)) as u32);
                            y += 16 + m;
                            group(f, &mut y, "Details");
                            info(f, &mut y, "Free", &bytes(free));
                            info(f, &mut y, "Data partition", &bytes(total));
                        }
                        None => info(f, &mut y, "Data partition", "Not available"),
                    }
                    info(f, &mut y, "Apps installed", &apps.map_or(String::from("..."), |n| format!("{n}")));
                }
                Page::Users => {
                    for u in &users {
                        let role = if u.first() { "Cannot be deleted" } else if u.admin { "Administrator" } else if u.child { "Child" } else { "User" };
                        let state = if u.you { "You" } else if u.logged_in { "Logged in" } else { "" };
                        f.list_row(at(Rect::new(x, y, w, row_h)), Some(Icon::Letter), &u.shown_name(), role, state, look, false);
                        y += row_h;
                    }
                    if users.is_empty() {
                        note(f, &mut y, FaceId::Body, Ink::Dim, "The session service is not running");
                    }
                    later(f, &mut y, &["Recovery key", "Change passphrase"]);
                    if users.len() > 1 {
                        group(f, &mut y, "Switch account");
                        note(f, &mut y, FaceId::Body, Ink::Dim, "Closes your apps and shows the sign-in screen.");
                        y += m / 2;
                        let r = Rect::new(bx, y, bw, bh);
                        f.button(at(r), Tone::Control, "Switch account", pressed == Some(Target::SwitchAccount));
                        hits.push((r, Target::SwitchAccount));
                        y += bh;
                    }
                    if users.iter().any(|u| u.you && !u.first() && !u.child) {
                        group(f, &mut y, "This account");
                        note(f, &mut y, FaceId::Body, Ink::Dim, "Deleting it erases everything in it for good.");
                        note(f, &mut y, FaceId::Body, Ink::Dim, "You are asked for your passphrase first.");
                        y += m / 2;
                        let r = Rect::new(bx, y, bw, bh);
                        f.button(at(r), Tone::Control, "Delete account", pressed == Some(Target::DeleteAccount));
                        hits.push((r, Target::DeleteAccount));
                        y += bh;
                    }
                }
                Page::Children => {
                    note(f, &mut y, FaceId::Body, Ink::Dim, "Choose what each child may do.");
                    y += m / 2;
                    for c in &children {
                        let r = Rect::new(x, y, w, row_h);
                        let t = Target::Child(c.uid as u8);
                        let said = match c.blocked() {
                            0 => String::from("Everything allowed"),
                            1 => String::from("1 thing blocked"),
                            n => format!("{n} things blocked"),
                        };
                        f.list_row(at(r), Some(Icon::Letter), &c.name, &said, "", opens, pressed == Some(t));
                        hits.push((r, t));
                        y += row_h;
                    }
                    y += m / 2;
                    let r = Rect::new(bx, y, bw, bh);
                    f.button(at(r), Tone::Accent, "Add child account", pressed == Some(Target::AddChild));
                    hits.push((r, Target::AddChild));
                    y += bh;
                }
                Page::Child => {
                    group(f, &mut y, "Allowed");
                    for (i, (bit, name)) in LIMITS.iter().enumerate() {
                        let r = Rect::new(x, y, w, row_h);
                        let t = Target::Limit(i as u8);
                        f.switch_row(at(r), name, "", shown_child.bits & bit == 0, true, pressed == Some(t));
                        hits.push((r, t));
                        y += row_h;
                    }
                    group(f, &mut y, "Apps");
                    if shown_child.apps.is_empty() {
                        note(f, &mut y, FaceId::Body, Ink::Dim, "Its apps show here once it has signed in.");
                    }
                    for (i, (_, name, blocked)) in shown_child.apps.iter().enumerate() {
                        let r = Rect::new(x, y, w, row_h);
                        let t = Target::ChildApp(i as u8);
                        f.switch_row(at(r), name, "", !blocked, true, pressed == Some(t));
                        hits.push((r, t));
                        y += row_h;
                    }
                    y += m / 2;
                    note(f, &mut y, FaceId::Body, Ink::Dim, "Changes apply the next time it signs in.");
                    if !said.is_empty() {
                        note(f, &mut y, FaceId::Body, Ink::Dim, &said);
                    }
                    y += m / 2;
                    let r = Rect::new(bx, y, bw, bh);
                    let t = Target::DeleteChild(shown_child.uid as u8);
                    f.button(at(r), Tone::Control, "Delete account", pressed == Some(t));
                    hits.push((r, t));
                    y += bh;
                }
                Page::Install => match &found {
                    None => note(f, &mut y, FaceId::Body, Ink::Dim, "The program manager did not answer"),
                    Some(list) if list.is_empty() => note(f, &mut y, FaceId::Body, Ink::Dim, "No .map files in internal storage"),
                    Some(list) => {
                        for (i, p) in list.iter().enumerate() {
                            let name = if p.name.is_empty() { &p.file } else { &p.name };
                            let what = match p.status {
                                0 if p.installed => format!("Version {}, replaces the installed app", p.version),
                                0 => format!("Version {}", p.version),
                                s => String::from(ctl::install_refusal(s)),
                            };
                            let r = Rect::new(x, y, w, row_h);
                            f.list_row(at(r), Some(Icon::Letter), name, &what, "", if p.status == 0 { opens } else { RowLook { dim: true, ..look } }, pressed == Some(Target::Package(i as u8)));
                            if p.status == 0 {
                                hits.push((r, Target::Package(i as u8)));
                            }
                            y += row_h;
                        }
                    }
                },
                Page::Package => {
                    if let Some(p) = found.as_ref().and_then(|l| l.get(package)) {
                        info(f, &mut y, "Name", &p.name);
                        info(f, &mut y, "Id", &p.id);
                        info(f, &mut y, "Version", &p.version);
                        info(f, &mut y, "File", &p.file);
                        group(f, &mut y, "Asks for");
                        let asks: Vec<&str> = ctl::ASKS.iter().enumerate().filter(|(k, _)| p.asks >> k & 1 != 0).map(|(_, n)| *n).collect();
                        if asks.is_empty() {
                            note(f, &mut y, FaceId::Body, Ink::Dim, "Nothing beyond showing a window");
                        }
                        for name in asks {
                            f.list_row(at(Rect::new(x, y, w, line)), None, name, "", "", look, false);
                            y += line;
                        }
                        y += m;
                        note(f, &mut y, FaceId::Body, Ink::Dim, "Install only apps you trust");
                        let r = Rect::new(bx, y, bw, bh);
                        f.button(at(r), Tone::Accent, if p.installed { "Replace" } else { "Install" }, pressed == Some(Target::Install));
                        hits.push((r, Target::Install));
                        y += bh;
                    }
                }
                Page::Apps => {
                    if limits & child::STORAGE_INSTALL == 0 {
                        let r = Rect::new(x, y, w, row_h);
                        f.list_row(at(r), Some(Icon::Storage), "Install from storage", "A .map file in internal storage", "", opens, pressed == Some(Target::InstallStorage));
                        hits.push((r, Target::InstallStorage));
                        y += row_h + m;
                    }
                    if apps_list.is_empty() {
                        note(f, &mut y, FaceId::Body, Ink::Dim, "The program manager did not answer");
                    }
                    for (i, (_, name)) in apps_list.iter().enumerate() {
                        let r = Rect::new(x, y, w, row_h);
                        f.list_row(at(r), Some(Icon::Letter), name, "", "", opens, pressed == Some(Target::App(i as u8)));
                        hits.push((r, Target::App(i as u8)));
                        y += row_h;
                    }
                }
                Page::App => match pol {
                    None => note(f, &mut y, FaceId::Body, Ink::Dim, "Not available"),
                    Some(p) => {
                        let mut any = false;
                        group(f, &mut y, "Permissions");
                        // the permissions the user is asked for: allowed or not (a "no" can be changed here after the app stopped asking)
                        let asks = consent.filter(|c| c.1);
                        if let Some((c, _)) = asks {
                            for (k, st) in c.iter().enumerate() {
                                let (Some(st), Some(perm)) = (st, Permission::from_index(k)) else { continue };
                                any = true;
                                let r = Rect::new(x, y, w, row_h);
                                let what = match st {
                                    ctl::Consent::Allowed => "Allowed",
                                    ctl::Consent::NotAsked => "Not asked yet",
                                    ctl::Consent::DeniedOnce => "Not allowed (it may ask once more)",
                                    ctl::Consent::Denied => "Not allowed",
                                };
                                f.switch_row(at(r), perm.name(), what, *st == ctl::Consent::Allowed, true, pressed == Some(Target::Consent(k as u8)));
                                hits.push((r, Target::Consent(k as u8)));
                                y += row_h;
                            }
                        }
                        for (i, (bit, name, what)) in ctl::PERMISSIONS.iter().enumerate() {
                            // (only what the program asks for: it can never get more; the network and the camera of an app that asks are the rows above)
                            if p.declared & bit == 0 || (asks.is_some() && (*bit == 2 || *bit == 256)) {
                                continue;
                            }
                            any = true;
                            let r = Rect::new(x, y, w, row_h);
                            f.switch_row(at(r), name, what, p.off & bit == 0, true, pressed == Some(Target::Perm(i as u8)));
                            hits.push((r, Target::Perm(i as u8)));
                            y += row_h;
                        }
                        if !any {
                            note(f, &mut y, FaceId::Body, Ink::Dim, "This app asks for none");
                        } else {
                            y += m / 2;
                            note(f, &mut y, FaceId::Caption, Ink::Dim, if p.running { "A change applies the next time the app starts." } else { "A change applies when the app starts." });
                        }
                        // Uninstall: not for the system's own programs (the shell, Settings, the picker)
                        let system = p.declared & (8 | 32) != 0 || matches!(self.apps_list.get(self.app).map(|a| a.0.as_str()), Some("settings" | "picker" | "start" | "systemui"));
                        // (a child who may not uninstall is not offered it)
                        if system || limits & child::UNINSTALL == 0 {
                            group(f, &mut y, "Storage");
                        }
                        if system {
                            note(f, &mut y, FaceId::Body, Ink::Dim, "A system app: it cannot be removed");
                        } else if limits & child::UNINSTALL == 0 {
                            let r = Rect::new(bx, y, bw, bh);
                            let label = if self.confirm_remove { "Tap again: delete the app and its data" } else { "Uninstall" };
                            f.button(at(r), if self.confirm_remove { Tone::Accent } else { Tone::Control }, label, pressed == Some(Target::Remove));
                            hits.push((r, Target::Remove));
                            y += bh;
                        }
                    }
                },
                Page::Developer => {
                    group(f, &mut y, "Computer");
                    let r = Rect::new(x, y, w, row_h);
                    let why = match usb {
                        Some(true) => "A computer on the cable can control the phone",
                        Some(false) => "The cable is shut",
                        None => "Not available on this device",
                    };
                    f.switch_row(at(r), "USB control", why, usb == Some(true), usb.is_some(), pressed == Some(Target::UsbControl));
                    if usb.is_some() {
                        hits.push((r, Target::UsbControl));
                    }
                    y += r.h + m;
                    let r = Rect::new(x, y, w, row_h);
                    let why = match usb_files {
                        Some(true) => "A computer on the cable sees your files",
                        Some(false) => "Your files are hidden from the cable",
                        None => "Not available on this device",
                    };
                    f.switch_row(at(r), "Internal storage access", why, usb_files == Some(true), usb_files.is_some(), pressed == Some(Target::UsbFiles));
                    if usb_files.is_some() {
                        hits.push((r, Target::UsbFiles));
                    }
                    y += r.h + m;
                    let r = Rect::new(x, y, w, row_h);
                    let why = match logs {
                        Some(true) => "The system log is saved in the logs folder",
                        Some(false) => "No logs are saved",
                        None => "Not available on this device",
                    };
                    f.switch_row(at(r), "Enable logs", why, logs == Some(true), logs.is_some(), pressed == Some(Target::Logs));
                    if logs.is_some() {
                        hits.push((r, Target::Logs));
                    }
                    y += r.h + m;
                    if usb.is_some() {
                        let r = Rect::new(bx, y, bw, bh);
                        let label = if confirm_boot { "Tap again to restart to fastboot" } else { "Restart to fastboot" };
                        f.button(at(r), if confirm_boot { Tone::Accent } else { Tone::Control }, label, pressed == Some(Target::BootLoader));
                        hits.push((r, Target::BootLoader));
                        y += r.h + m;
                        if confirm_boot {
                            note(f, &mut y, FaceId::Body, Ink::Dim, "The phone stays in fastboot until a computer brings it back");
                        }
                    }
                    let r = Rect::new(bx, y, bw, bh);
                    f.button(at(r), if confirm_restart { Tone::Accent } else { Tone::Control }, if confirm_restart { "Tap again to restart" } else { "Restart" }, pressed == Some(Target::Restart));
                    hits.push((r, Target::Restart));
                    y += r.h + m;
                    let r = Rect::new(bx, y, bw, bh);
                    f.button(at(r), if confirm_off { Tone::Accent } else { Tone::Control }, if confirm_off { "Tap again to shut down" } else { "Shut down" }, pressed == Some(Target::ShutDown));
                    hits.push((r, Target::ShutDown));
                    y += r.h + m;
                    group(f, &mut y, "Running programs");
                    if running.is_empty() {
                        note(f, &mut y, FaceId::Body, Ink::Dim, "The program manager did not answer");
                    }
                    for (i, name, s) in &running {
                        let mut what = format!("Task {}", s.task);
                        if s.restarts > 0 {
                            what += &format!(", {} restart{}", s.restarts, if s.restarts == 1 { "" } else { "s" });
                        }
                        let r = Rect::new(x, y, w, row_h);
                        f.list_row(at(r), Some(Icon::Letter), name, &what, "", opens, pressed == Some(Target::App(*i as u8)));
                        hits.push((r, Target::App(*i as u8)));
                        y += row_h;
                    }
                    later(f, &mut y, &["Show touches", "Allow unsigned apps"]);
                }
                Page::Time => {
                    let (d, t) = clock().unwrap_or((String::from("Not set"), String::from("--:--")));
                    y += f.hero(x + pad, top + y, &t, &d) + m;
                    let r = Rect::new(x, y, w, row_h);
                    let why = if time_auto { "From the network" } else { "Set by hand" };
                    f.switch_row(at(r), "Set time automatically", why, time_auto, true, pressed == Some(Target::TimeAuto));
                    hits.push((r, Target::TimeAuto));
                    y += r.h + m;
                    if !time_auto {
                        for (name, value, t) in [("Date", d.as_str(), Target::SetDate), ("Time", t.as_str(), Target::SetClock)] {
                            let r = Rect::new(x, y, w, row_h);
                            f.list_row(at(r), None, name, "", value, opens, pressed == Some(t));
                            hits.push((r, t));
                            y += r.h;
                        }
                        f.text(x + pad, top + y + 12, FaceId::Body, Ink::Secondary, "With a wrong date, secure connections fail.");
                        y += body_h + m + 12;
                    }
                    let zone = metallium_window::clock::zone(metallium_window::clock::zone_id());
                    let r = Rect::new(x, y, w, row_h);
                    f.list_row(at(r), None, "Time zone", &format!("{} ({})", zone.name, zone.label(utc_now())), "", opens, pressed == Some(Target::Open(Page::Zone)));
                    hits.push((r, Target::Open(Page::Zone)));
                    y += r.h;
                }
                Page::Zone => {
                    let now = utc_now();
                    let chosen = metallium_window::clock::zone_id();
                    for z in metallium_window::clock::ZONES {
                        let r = Rect::new(x, y, w, row_h);
                        let what = if z.id == chosen { format!("{}, chosen", z.label(now)) } else { z.label(now) };
                        f.list_row(at(r), None, z.name, &what, "", RowLook { divider: true, ..look }, pressed == Some(Target::Zone(z.id)));
                        hits.push((r, Target::Zone(z.id)));
                        y += r.h;
                    }
                }
                Page::About => {
                    let (cpus, pages, free, hz) = machine();
                    let (sw, sh) = f.size();
                    y += f.hero(x + pad, top + y, "MetalliumOS", "") + m;
                    group(f, &mut y, "This device");
                    info(f, &mut y, "Processors", &format!("{cpus}"));
                    info(f, &mut y, "Memory", &format!("{} free of {}", bytes(free * 4096), bytes(pages * 4096)));
                    info(f, &mut y, "Screen", &format!("{sw} x {sh}"));
                    let up = ticks() / hz;
                    info(f, &mut y, "Up for", &format!("{} h {:02} min", up / 3600, up % 3600 / 60));
                }
            }
            if !said.is_empty() {
                f.text(x + pad, top + y + m / 2, FaceId::Body, Ink::Secondary, &said);
                y += m / 2 + line_h(FaceId::Body);
            }
            y += m;
            end = y;
        });
        self.scroll = scroll;
        self.hits = hits;
        if self.end != end {
            self.end = end;
            self.redraw();
        }
    }

    fn animating(&self, now: u64) -> bool {
        // (also while the users have not been read yet: the role comes a moment after the start)
        (self.page == Page::Time && now < self.settling) || self.scroll.moving(now) || (self.page == Page::Storage && self.apps_list.is_empty()) || ((self.users.is_empty() || (self.wifi.borrow().is_none() && !self.no_wifi)) && self.tries < 300)
    }

    fn pointer(&mut self, id: u8, phase: Phase, x: i32, y: i32) -> bool {
        // (a finger on a slider sets it, and does not scroll the page)
        let track = |hits: &[(Rect, Target)], t: Target| hits.iter().find(|(_, h)| *h == t).map(|&(r, _)| r.inflate(-16)).unwrap_or_default();
        if let Some((sid, which)) = self.sliding.filter(|s| s.0 == id) {
            let _ = sid;
            let r = track(&self.hits, which);
            let done = matches!(phase, Phase::Up | Phase::Cancel);
            match which {
                Target::HueA | Target::HueB | Target::LightA | Target::LightB | Target::Smooth | Target::Drift | Target::Direction | Target::Speed | Target::Strength | Target::Softness | Target::Size => self.set_look(which, ui::slider_value(r, x), done),
                Target::Volume => self.set_volume(ui::slider_value(r, x)),
                Target::Timeout => self.set_timeout(ui::slider_value(r, x)),
                _ => self.set_brightness(ui::slider_value(r, x), done),
            }
            if done {
                self.sliding = None;
            }
            return true;
        }
        if phase == Phase::Down {
            if let Some((cx, cy)) = self.content_at(x, y) {
                let which = self.hit(cx, cy).filter(|t| matches!(t, Target::Brightness | Target::Timeout | Target::Volume | Target::HueA | Target::HueB | Target::LightA | Target::LightB | Target::Smooth | Target::Drift | Target::Direction | Target::Speed | Target::Strength | Target::Softness | Target::Size));
                if let Some(which) = which {
                    self.sliding = Some((id, which));
                    let r = track(&self.hits, which);
                    match which {
                        Target::HueA | Target::HueB | Target::LightA | Target::LightB | Target::Smooth | Target::Drift | Target::Direction | Target::Speed | Target::Strength | Target::Softness | Target::Size => self.set_look(which, ui::slider_value(r, x), false),
                        Target::Volume => self.set_volume(ui::slider_value(r, x)),
                        Target::Timeout => self.set_timeout(ui::slider_value(r, x)),
                                _ => self.set_brightness(ui::slider_value(r, x), false),
                    }
                    return true;
                }
            }
        }
        match self.scroll.pointer(self.area, id, phase, x, y, ticks()) {
            Touch::Down(cx, cy) => {
                self.pressed = self.hit(cx, cy).filter(|t| matches!(t, Target::Open(_) | Target::Zone(_) | Target::TimeAuto | Target::SetDate | Target::SetClock | Target::Account | Target::App(_) | Target::InstallStorage | Target::Package(_) | Target::Install | Target::Perm(_) | Target::Network(_) | Target::Scan | Target::Disconnect | Target::WifiSwitch | Target::UsbControl | Target::UsbFiles | Target::Logs | Target::BootLoader | Target::Restart | Target::ShutDown | Target::DeleteAccount | Target::AddChild | Target::DeleteChild(_) | Target::Child(_) | Target::Limit(_) | Target::ChildApp(_) | Target::SwitchAccount | Target::Connect | Target::Particles | Target::Reset | Target::LargeText | Target::Contrast | Target::Language(_) ));
                self.pressed.is_some()
            }
            // (the page follows the finger: drawn again on every move, a lit row going dark)
            Touch::Scrolling => {
                self.pressed = None;
                true
            }
            Touch::Tap(cx, cy) => {
                self.pressed = None;
                let what = self.hit(cx, cy);
                // (a tap on the passphrase field types there; anywhere else it stops)
                if self.page == Page::WifiJoin {
                    let fr = self.hits.iter().find(|(_, t)| *t == Target::Field).map(|&(r, _)| Rect::new(r.x, r.y + self.area.y - self.scroll.offset(), r.w, r.h)).unwrap_or_default();
                    self.field.tap(fr, x, y);
                }
                match what {
                    Some(Target::Open(p)) => self.open(p),
                    Some(Target::Account) => self.open(Page::Users),
                    Some(Target::Zone(id)) => {
                        if let Some(s) = self.sys {
                            match s.time_zone(Some(id)) {
                                Ok(z) => {
                                    metallium_window::clock::set_zone(z);
                                    self.return_to(Page::Time);
                                }
                                Err(_) => self.said = String::from("The time zone could not be changed"),
                            }
                        }
                    }
                    Some(Target::Scan) => self.wifi_send(wp::Command::new(0, wp::Op::Scan)),
                    Some(Target::Disconnect) => self.wifi_send(wp::Command::new(0, wp::Op::Disconnect)),
                    Some(Target::WifiSwitch) => {
                        let off = self.wifi.borrow().as_ref().is_some_and(|l| l.now.state == WState::Off);
                        self.wifi_send(wp::Command::new(0, if off { wp::Op::On } else { wp::Op::Off }));
                    }
                    Some(Target::Network(i)) => {
                        let n = self.wifi.borrow().as_ref().and_then(|l| l.now.nets().get(i as usize).copied());
                        if let Some(n) = n {
                            self.join = Some(n);
                            self.field.clear();
                            self.open(Page::WifiJoin);
                            if n.protected {
                                self.field.focus();
                            }
                        }
                    }
                    Some(Target::Connect) => self.connect(),
                    Some(Target::Particles) => {
                        if let Some(s) = self.sys {
                            let now = s.theme().unwrap_or_default();
                            if s.set_theme(&Theme { flags: now.flags ^ Theme::NO_PARTICLES, ..now }).is_err() {
                                self.said = String::from("The particles could not be changed");
                            }
                        }
                    }
                    Some(t @ (Target::LargeText | Target::Contrast | Target::Language(_))) => {
                        if let Some(s) = self.sys {
                            let now = s.theme().unwrap_or_default();
                            let new = match t {
                                Target::LargeText => Theme { flags: now.flags ^ Theme::LARGE_TEXT, ..now },
                                Target::Contrast => Theme { flags: now.flags ^ Theme::HIGH_CONTRAST, ..now },
                                Target::Language(l) => Theme { lang: l as u8, ..now },
                                _ => now,
                            };
                            if s.set_theme(&new).is_err() {
                                self.said = String::from("It could not be changed");
                            }
                        }
                    }
                    Some(Target::Reset) => self.reset_look(),
                    Some(Target::DeleteAccount) => {
                        if let Some(s) = self.sys {
                            if s.remove_user(0).is_err() {
                                self.said = String::from("The account cannot be deleted here");
                            }
                        }
                    }
                    Some(Target::DeleteChild(uid)) => {
                        if let Some(s) = self.sys {
                            if s.remove_user(uid).is_err() {
                                self.said = String::from("The account cannot be deleted here");
                            }
                        }
                    }
                    Some(Target::Child(uid)) => {
                        if let Some(c) = self.children.iter().find(|c| c.uid == uid as u32) {
                            self.child = c.clone();
                            self.open(Page::Child);
                        }
                    }
                    Some(Target::Limit(i)) => {
                        let bit = LIMITS.get(i as usize).map_or(0, |l| l.0);
                        self.change_child(child::SET, self.child.bits ^ bit, 0);
                    }
                    Some(Target::ChildApp(i)) => {
                        if let Some((id, _, blocked)) = self.child.apps.get(i as usize) {
                            let mut raw = [0u8; 16];
                            let n = id.len().min(16);
                            raw[..n].copy_from_slice(&id.as_bytes()[..n]);
                            let what = if *blocked { child::ALLOW } else { child::BLOCK };
                            self.change_child(what, u64::from_le_bytes(raw[..8].try_into().unwrap()), u64::from_le_bytes(raw[8..].try_into().unwrap()));
                        }
                    }
                    Some(Target::AddChild) => {
                        let w = self.win.borrow().as_ref().and_then(|a| a.window());
                        if let (Some(s), Some(w)) = (self.sys, w) {
                            if s.add_user(w).is_err() {
                                self.said = String::from("An account cannot be added here");
                            }
                        }
                    }
                    Some(Target::SwitchAccount) => {
                        if let Some(s) = self.sys {
                            if s.sign_out().is_err() {
                                self.said = String::from("Cannot sign out here");
                            }
                        }
                    }
                    Some(Target::UsbControl) => {
                        if let (Some(s), Some(on)) = (self.sys, self.usb) {
                            match s.usb_control(Some(!on)) {
                                Ok(v) => self.usb = v,
                                Err(_) => self.said = String::from("USB control could not be changed"),
                            }
                        }
                    }
                    Some(Target::BootLoader) => {
                        if !self.confirm_boot {
                            self.confirm_boot = true;
                        } else if let Some(s) = self.sys {
                            self.confirm_boot = false;
                            self.said = match s.boot_loader() {
                                Ok(()) => String::from("Restarting to fastboot..."),
                                Err(_) => String::from("Cannot restart to fastboot here"),
                            };
                        }
                    }
                    Some(Target::Restart) => {
                        if !self.confirm_restart {
                            self.confirm_restart = true;
                        } else if let Some(s) = self.sys {
                            self.confirm_restart = false;
                            self.said = match s.restart() {
                                Ok(()) => String::from("Restarting..."),
                                Err(_) => String::from("Cannot restart here"),
                            };
                        }
                    }
                    Some(Target::ShutDown) => {
                        if !self.confirm_off {
                            self.confirm_off = true;
                        } else if let Some(s) = self.sys {
                            self.confirm_off = false;
                            self.said = match s.shut_down() {
                                Ok(()) => String::from("Shutting down..."),
                                Err(_) => String::from("Cannot shut down here"),
                            };
                        }
                    }
                    Some(Target::Logs) => {
                        if let (Some(s), Some(on)) = (self.sys, self.logs) {
                            match s.keep_logs(Some(!on)) {
                                Ok(v) => self.logs = v,
                                Err(_) => self.said = String::from("Logs could not be changed"),
                            }
                        }
                    }
                    Some(Target::UsbFiles) => {
                        if let (Some(s), Some(on)) = (self.sys, self.usb_files) {
                            match s.usb_files(Some(!on)) {
                                Ok(v) => self.usb_files = v,
                                Err(_) => self.said = String::from("Storage access could not be changed"),
                            }
                        }
                    }
                    Some(Target::App(i)) => {
                        self.from_developer = self.page == Page::Developer;
                        self.app = i as usize;
                        self.open(Page::App);
                    }
                    Some(Target::InstallStorage) => {
                        self.found = None;
                        self.open(Page::Install);
                    }
                    Some(Target::Package(i)) => {
                        self.package = i as usize;
                        self.open(Page::Package);
                    }
                    Some(Target::Install) => self.install(),
                    Some(Target::Perm(i)) => self.toggle(i as usize),
                    Some(Target::Consent(k)) => self.toggle_consent(k as usize),
                    Some(Target::Remove) => self.remove(),
                    // (the sliders follow the finger above, and the field was given the tap: a tap does nothing more)
                    Some(Target::TimeAuto) => {
                        if let Some(s) = self.sys {
                            match s.time_auto(Some(!self.time_auto)) {
                                Ok(on) => {
                                    self.time_auto = on;
                                }
                                Err(_) => self.said = String::from("The time could not be changed"),
                            }
                        }
                    }
                    Some(Target::SetDate) => {
                        let (y, m, d) = date_and_time().0;
                        if let Some(w) = self.win.borrow().as_ref() {
                            w.pick(PICK_DATE, app::Pick::Date { year: y as i32, month: m, day: d, first: 2024, last: 2099 });
                        }
                    }
                    Some(Target::SetClock) => {
                        let (hour, minute) = date_and_time().1;
                        if let Some(w) = self.win.borrow().as_ref() {
                            w.pick(PICK_TIME, app::Pick::Time { hour, minute });
                        }
                    }
                    Some(Target::Brightness | Target::Timeout | Target::Volume | Target::HueA | Target::LightA | Target::HueB | Target::LightB | Target::Smooth | Target::Drift) => {}
                    Some(Target::Direction | Target::Speed | Target::Strength | Target::Softness | Target::Size | Target::Field) => {}
                    // (no `_` here: a target without an arm does not build. A tap's handlers were once lost unnoticed behind one.)
                    None => {}
                }
                true
            }
            Touch::None => matches!(phase, Phase::Up | Phase::Cancel) && self.pressed.take().is_some(),
        }
    }

    fn key(&mut self, code: u32, down: bool, mods: u32) -> bool {
        if self.page == Page::WifiJoin {
            match self.field.key(code, down, mods) {
                Edit::Ignored => {}
                Edit::Submit => {
                    self.connect();
                    return true;
                }
                Edit::Changed | Edit::Done => return true,
            }
        }
        // (Escape on a keyboard: back to the list)
        down && code == ui::keymap::ESC && self.back()
    }

    fn back(&mut self) -> bool {
        match self.page {
            Page::Main => false,
            Page::App => {
                self.return_to(if self.from_developer { Page::Developer } else { Page::Apps });
                true
            }
            Page::Install => {
                self.return_to(Page::Apps);
                true
            }
            Page::Child => {
                self.return_to(Page::Children);
                true
            }
            Page::Package => {
                self.return_to(Page::Install);
                true
            }
            Page::Wallpaper | Page::Particles => {
                self.return_to(Page::Look);
                true
            }
            Page::Zone => {
                self.return_to(Page::Time);
                true
            }
            Page::WifiJoin => {
                self.field.clear();
                self.field.blur();
                self.return_to(Page::Wifi);
                true
            }
            _ => {
                self.return_to(Page::Main);
                true
            }
        }
    }
}

#[derive(Default)]
struct Settings {
    win: Option<AppWindow>,
    stale: Rc<core::cell::Cell<bool>>,
    /// An app whose page was asked for (the home screen's "permissions": an `app.settings` intent), until the view opens it.
    want: Rc<RefCell<Option<String>>>,
}

impl UIAbility for Settings {
    fn on_create(&mut self, ctx: &AppContext) {
        println!("[settings] started");
        let slot = Rc::new(RefCell::new(None));
        let mut view = SettingsView {
            win: slot.clone(),
            sys: None,
            page: Page::Main,
            area: Rect::default(),
            scroll: Scroll::new(),
            end: 0,
            hits: Vec::new(),
            pressed: None,
            bright: 100, time_auto: true, settling: 0,
            timeout: 60,
            volume: 60,
            sliding: None,
            drag: None,
            users: Vec::new(), children: Vec::new(), limits: 0, child: Child::default(), 
            space: None,
            said: String::new(),
            stale: self.stale.clone(),
            want: self.want.clone(),
            tries: 0,
            count_apps: false,
            wifi: Rc::new(RefCell::new(None)),
            addr: Rc::new(RefCell::new(None)),
            no_wifi: false,
            join: None,
            field: TextField::with_max(64),
            apps_list: Vec::new(),
            running: Vec::new(),
            from_developer: false,
            found: None,
            package: 0,
            usb: None,
            usb_files: None,
            logs: None,
            app: 0,
            pol: None,
            consent: None,
            confirm_remove: false,
            confirm_boot: false,
            confirm_restart: false,
            confirm_off: false,
            battery: Rc::new(RefCell::new(None)),
        };
        view.refresh();
        // the Wi-Fi driver's status page, read every 300 ms: the window is drawn again when it says something new
        let (link, w2, addr) = (view.wifi.clone(), slot.clone(), view.addr.clone());
        let (power, sys) = (view.battery.clone(), view.sys);
        ctx.spawn(async move {
            let mut n = 0u32;
            loop {
                async_rt::sleep(30).await;
                let mut changed = link.borrow_mut().as_mut().is_some_and(|l| l.read());
                // the address, from the network service, about once a second while the Wi-Fi is connected (none otherwise, or before DHCP has one)
                n = n.wrapping_add(1);
                let connected = link.borrow().as_ref().is_some_and(|l| l.now.state == WState::Connected);
                if !connected || n % 3 == 0 {
                    let now = if connected { net::config().ok().map(|c| format!("{}", c.addr)) } else { None };
                    if *addr.borrow() != now {
                        *addr.borrow_mut() = now;
                        changed = true;
                    }
                }
                // the battery, every three seconds or so
                if n % 10 == 0 {
                    if let Some(b) = sys.and_then(|s| s.battery().ok()) {
                        if *power.borrow() != b {
                            *power.borrow_mut() = b;
                            changed = true;
                        }
                    }
                }
                if changed {
                    if let Some(w) = w2.borrow().as_ref() {
                        w.invalidate();
                    }
                }
            }
        });
        let w = app::open(ctx, "Settings", view);
        *slot.borrow_mut() = Some(w.clone());
        self.win = Some(w);
    }
    /// The home screen asks for an app's page (`handles = app.settings main`; the data is the app's id, or `page:wifi` or `page:bluetooth`).
    fn on_intent(&mut self, _ctx: &AppContext, intent: &metallium_programs::intents::Intent) {
        if intent.action != "app.settings" {
            return;
        }
        println!("[settings] {}'s page asked for by {}", intent.data, intent.from);
        *self.want.borrow_mut() = Some(intent.data.clone());
        if let Some(w) = &self.win {
            w.hold_for_fade();
            w.invalidate();
        }
    }
    fn on_foreground(&mut self, _ctx: &AppContext) {
        // (what the pages show may have changed meanwhile: a user added, the brightness from the shade)
        self.stale.set(true);
        if let Some(w) = &self.win {
            w.invalidate();
        }
    }
}

metallium_app!(Settings);
