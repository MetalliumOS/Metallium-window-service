#![no_std]
#![no_main]
// Settings: the system's settings, a list of sections as Android's, each a page of its own. What works is real: the screen's brightness and the system's accent
// (through the window service, kept for the next boot by SystemUI), the users (the list, Add user), the data partition's space, the clock, and what the machine
// is. What has nothing behind it yet (sound, Bluetooth, the battery, setting the clock, the recovery key) is shown with a note that says so. Wi-Fi: the
// Wi-Fi service's networks and connecting, where the machine has one.
extern crate alloc;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use metallium_draw::{FaceId, Rect};
use metallium_programs::app::*;
use metallium_programs::time::SystemTime;
use metallium_programs::*;
use metallium_window::os::app::{self, AppWindow, View};
use metallium_window::os::{connect, Windows};
use metallium_window::proto::Phase;
use metallium_window::ui::{self, Frame, Ink, Scroll, Theme, Tone, Touch};
use metallium_window::User;

/// The note under what has nothing behind it yet.
const NOT_YET: &str = "Not implemented yet";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    Main,
    Wifi,
    Display,
    Sound,
    Bluetooth,
    Battery,
    Storage,
    Users,
    Time,
    About,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Page::Main => "Settings",
            Page::Wifi => "Wi-Fi",
            Page::Display => "Display",
            Page::Sound => "Sound",
            Page::Bluetooth => "Bluetooth",
            Page::Battery => "Battery",
            Page::Storage => "Storage",
            Page::Users => "Users",
            Page::Time => "Date & time",
            Page::About => "About",
        }
    }
}

/// The main page's sections, in order.
const SECTIONS: [Page; 9] = [Page::Wifi, Page::Display, Page::Sound, Page::Bluetooth, Page::Battery, Page::Storage, Page::Users, Page::Time, Page::About];

/// The accents to choose from: the system's own first.
const ACCENTS: [(u32, &str); 6] = [(0x52307C, "Purple"), (0x2EC4B6, "Teal"), (0x2F6FDE, "Blue"), (0xE07A2F, "Orange"), (0xD6457A, "Pink"), (0x3E9B4F, "Green")];

/// What can be touched.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Open(Page),
    Brightness,
    Accent(usize),
    AddUser,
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
    sliding: Option<u8>,
    users: Vec<User>,
    /// The data partition: (free, total) bytes.
    space: Option<(u64, u64)>,
    /// A line about what just happened (an error, mostly).
    said: String,
    /// What the pages show is to be read again (the app came to the front); and how often the users were asked for without an answer.
    stale: Rc<core::cell::Cell<bool>>,
    tries: u32,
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
        self.page = p;
        self.scroll = Scroll::new();
        self.end = 0;
        self.said.clear();
        self.refresh();
    }

    fn refresh(&mut self) {
        if self.sys.is_none() {
            self.sys = connect();
        }
        if let Some(s) = self.sys {
            if let Ok(b) = s.brightness(None) {
                self.bright = b;
            }
            match s.users() {
                Ok(u) => self.users = u,
                Err(e) if self.tries == 1 || self.tries == 299 => println!("[settings] the users could not be read ({e:?})"),
                Err(_) => {}
            }
        }
        self.space = fs::Fs::open().ok().and_then(|f| f.space().ok());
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

    fn set_accent(&mut self, i: usize, now: &Theme) {
        let Some(s) = self.sys else { return };
        let t = Theme { accent: ACCENTS[i].0, ..*now };
        if s.set_theme(&t).is_err() {
            self.said = String::from("The accent could not be changed");
        } else {
            println!("[settings] accent {}", ACCENTS[i].1);
        }
    }

    fn add_user(&mut self) {
        let w = self.win.borrow().as_ref().and_then(|w| w.window());
        match (self.sys, w) {
            (Some(s), Some(w)) => {
                if s.add_user(w).is_err() {
                    self.said = String::from("Only an administrator can add users");
                }
            }
            _ => self.said = String::from("Add user is not available"),
        }
    }

    /// The summary under a section on the main page.
    fn summary(&self, p: Page) -> String {
        match p {
            Page::Wifi => String::from("No Wi-Fi service on this device"),
            Page::Display => {
                let accent = self.sys.and_then(|s| s.theme().ok()).and_then(|t| ACCENTS.iter().find(|a| a.0 == t.accent)).map_or(String::from("own"), |a| a.1.to_lowercase());
                format!("Brightness {} %, {accent} accent", self.bright)
            }
            Page::Sound | Page::Bluetooth | Page::Battery => String::from(NOT_YET),
            Page::Storage => self.space.map_or(String::from("Not available"), |(free, total)| format!("{} free of {}", bytes(free), bytes(total))),
            Page::Users => match self.users.len() {
                0 => String::from("Not available"),
                1 => String::from("1 user"),
                n => format!("{n} users"),
            },
            Page::Time => clock().map_or(String::from("Not set"), |(d, t)| format!("{t}, {d}")),
            Page::About => String::from("MetalliumOS"),
            Page::Main => String::new(),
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

/// The date and the time (UTC), if the machine knows them.
fn clock() -> Option<(String, String)> {
    let s = SystemTime::now()?.unix_secs();
    let (days, rem) = (s / 86400, s % 86400);
    // (days since 1970-01-01 to a civil date: H. Hinnant's algorithm)
    let z = days as i64 + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    Some((format!("{d} {} {y}", MONTHS[(m - 1) as usize]), format!("{:02}:{:02}", rem / 3600, rem % 3600 / 60)))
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
    fn draw(&mut self, f: &mut Frame) {
        let c = f.content();
        let top = f.title(self.page.title());
        let m = f.margin();
        let safe = f.safe();
        self.area = Rect::new(c.x, top, c.w, (safe.y + safe.h - top).max(0));
        let area = self.area;
        let (w, th) = (area.w, *f.theme());
        let row_h = f.row_height();
        // (where a row's text starts: headings and notes line up with it)
        let pad = (row_h / 5).max(12);
        // (the role is given a moment after the app starts, and the users may have changed meanwhile: read again until there is an answer, and when asked)
        if self.stale.replace(false) || (self.users.is_empty() && self.tries < 300) {
            self.tries += 1;
            self.refresh();
        }
        let pressed = self.pressed;
        let mut hits = Vec::new();
        let mut scroll = self.scroll;
        let mut end = 0;
        let page = self.page;
        let summaries: Vec<String> = SECTIONS.iter().map(|&p| self.summary(p)).collect();
        let (bright, users, space, said) = (self.bright, self.users.clone(), self.space, self.said.clone());
        f.scrolled(area, &mut scroll, self.end.max(1), |f, top| {
            let x = area.x;
            let mut y = 0;
            let at = |r: Rect| Rect::new(r.x, top + r.y, r.w, r.h);
            // a row that does nothing (a value, or a note)
            let mut info = |f: &mut Frame, y: &mut i32, title: &str, summary: &str, value: &str| {
                f.row(at(Rect::new(x, *y, w, row_h)), title, summary, value, false, false);
                *y += row_h;
            };
            match page {
                Page::Main => {
                    for (i, &p) in SECTIONS.iter().enumerate() {
                        let r = Rect::new(x, y, w, row_h);
                        f.row(at(r), p.title(), &summaries[i], "", true, pressed == Some(Target::Open(p)));
                        hits.push((r, Target::Open(p)));
                        y += row_h;
                    }
                }
                Page::Wifi => {
                    f.switch_row(at(Rect::new(x, y, w, row_h)), "Use Wi-Fi", "No Wi-Fi service on this device", false, false, false);
                    y += row_h;
                }
                Page::Display => {
                    y += f.section(x + pad, top + y, "BRIGHTNESS") + m / 2;
                    let r = Rect::new(x, y, w, row_h / 2);
                    f.slider(at(r), bright);
                    hits.push((r.inflate(16), Target::Brightness));
                    y += r.h + 12;
                    f.text_right(x + w, top + y, FaceId::Caption, Ink::Dim, &format!("{bright} %"));
                    y += line_h(FaceId::Caption) + m;
                    let chosen = ACCENTS.iter().find(|a| a.0 == th.accent).map_or("", |a| a.1);
                    y += f.section(x + pad, top + y, &format!("ACCENT  {}", chosen.to_uppercase())) + m / 2;
                    let n = ACCENTS.len() as i32;
                    let gap = m / 2;
                    let s = ((w - (n - 1) * gap) / n).min(row_h);
                    for (i, (color, _)) in ACCENTS.iter().enumerate() {
                        let r = Rect::new(x + i as i32 * (s + gap), y, s, s);
                        if th.accent == *color {
                            let _ = f.list().fill_round(at(r), s / 2, th.ink, 255);
                            let _ = f.list().fill_round(at(r.inflate(-6)), s / 2 - 6, *color, 255);
                        } else {
                            let _ = f.list().fill_round(at(r), s / 2, *color, 255);
                        }
                        hits.push((r, Target::Accent(i)));
                    }
                    y += s + m;
                    info(f, &mut y, "Text size", NOT_YET, "");
                    info(f, &mut y, "Screen timeout", NOT_YET, "");
                }
                Page::Sound => {
                    y += f.section(x + pad, top + y, "VOLUME") + m / 2;
                    let r = Rect::new(x, y, w, row_h / 2);
                    f.tile(at(r), Tone::Control, false);
                    y += r.h + 12;
                    f.text(x + pad, top + y, FaceId::Body, Ink::Dim, NOT_YET);
                    y += line_h(FaceId::Body) + m;
                    info(f, &mut y, "Ringtone", NOT_YET, "");
                    info(f, &mut y, "Vibrate on touch", NOT_YET, "");
                }
                Page::Bluetooth => {
                    f.switch_row(at(Rect::new(x, y, w, row_h)), "Use Bluetooth", NOT_YET, false, false, false);
                    y += row_h;
                }
                Page::Battery => {
                    info(f, &mut y, "Charge", NOT_YET, "");
                    info(f, &mut y, "Battery saver", NOT_YET, "");
                }
                Page::Storage => {
                    match space {
                        Some((free, total)) => {
                            let used = total.saturating_sub(free);
                            let r = Rect::new(x, y, w, row_h / 3);
                            f.slider(at(r), (used * 100 / total.max(1)) as u8);
                            y += r.h + m / 2;
                            info(f, &mut y, "Used", "", &bytes(used));
                            info(f, &mut y, "Free", "", &bytes(free));
                            info(f, &mut y, "Data partition", "", &bytes(total));
                        }
                        None => info(f, &mut y, "Data partition", "Not available", ""),
                    }
                    let n = apps::list().map_or(0, |l| l.len());
                    info(f, &mut y, "Apps installed", "", &format!("{n}"));
                }
                Page::Users => {
                    for u in &users {
                        let role = if u.admin { "Administrator" } else { "User" };
                        let state = if u.you { "You" } else if u.logged_in { "Logged in" } else { "" };
                        info(f, &mut y, &u.name, role, state);
                    }
                    if users.is_empty() {
                        info(f, &mut y, "No users", "The session service is not running", "");
                    }
                    y += m / 2;
                    let r = Rect::new(x, y, w, row_h * 3 / 4);
                    f.button(at(r), Tone::Accent, "Add user", pressed == Some(Target::AddUser));
                    hits.push((r, Target::AddUser));
                    y += r.h + m;
                    info(f, &mut y, "Recovery key", NOT_YET, "");
                    info(f, &mut y, "Change passphrase", NOT_YET, "");
                }
                Page::Time => {
                    let (d, t) = clock().unwrap_or((String::from("Not set"), String::from("--:--")));
                    info(f, &mut y, "Time", "UTC", &t);
                    info(f, &mut y, "Date", "", &d);
                    info(f, &mut y, "Set the time", NOT_YET, "");
                    info(f, &mut y, "Time zone", NOT_YET, "");
                }
                Page::About => {
                    let (cpus, pages, free, hz) = machine();
                    let (sw, sh) = f.size();
                    info(f, &mut y, "System", "", "MetalliumOS");
                    info(f, &mut y, "Processors", "", &format!("{cpus}"));
                    info(f, &mut y, "Memory", "", &format!("{} of {}", bytes(free * 4096), bytes(pages * 4096)));
                    info(f, &mut y, "Screen", "", &format!("{sw} x {sh}"));
                    let up = ticks() / hz;
                    info(f, &mut y, "Up for", "", &format!("{} h {:02} min", up / 3600, up % 3600 / 60));
                }
            }
            if !said.is_empty() {
                f.text(x + 16, top + y + m / 2, FaceId::Body, Ink::Secondary, &said);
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
        self.scroll.moving(now) || (self.users.is_empty() && self.tries < 300)
    }

    fn pointer(&mut self, id: u8, phase: Phase, x: i32, y: i32) -> bool {
        // (a finger on the brightness slider sets it, and does not scroll the page)
        if self.sliding == Some(id) {
            let r = self.hits.iter().find(|(_, t)| *t == Target::Brightness).map(|&(r, _)| r.inflate(-16)).unwrap_or_default();
            let done = matches!(phase, Phase::Up | Phase::Cancel);
            self.set_brightness(ui::slider_value(r, x), done);
            if done {
                self.sliding = None;
            }
            return true;
        }
        if phase == Phase::Down {
            if let Some((cx, cy)) = self.content_at(x, y) {
                if self.hit(cx, cy) == Some(Target::Brightness) {
                    self.sliding = Some(id);
                    let r = self.hits.iter().find(|(_, t)| *t == Target::Brightness).map(|&(r, _)| r.inflate(-16)).unwrap_or_default();
                    self.set_brightness(ui::slider_value(r, x), false);
                    return true;
                }
            }
        }
        match self.scroll.pointer(self.area, id, phase, x, y, ticks()) {
            Touch::Down(cx, cy) => {
                self.pressed = self.hit(cx, cy).filter(|t| matches!(t, Target::Open(_) | Target::AddUser));
                self.pressed.is_some()
            }
            Touch::Scrolling => self.pressed.take().is_some(),
            Touch::Tap(cx, cy) => {
                self.pressed = None;
                match self.hit(cx, cy) {
                    Some(Target::Open(p)) => self.open(p),
                    Some(Target::Accent(i)) => {
                        let t = self.sys.and_then(|s| s.theme().ok()).unwrap_or_default();
                        self.set_accent(i, &t);
                    }
                    Some(Target::AddUser) => self.add_user(),
                    _ => {}
                }
                true
            }
            Touch::None => matches!(phase, Phase::Up | Phase::Cancel) && self.pressed.take().is_some(),
        }
    }

    fn key(&mut self, code: u32, down: bool, _mods: u32) -> bool {
        // (Escape on a keyboard: back to the list)
        down && code == ui::keymap::ESC && self.back()
    }

    fn back(&mut self) -> bool {
        if self.page == Page::Main {
            return false;
        }
        self.open(Page::Main);
        true
    }
}

#[derive(Default)]
struct Settings {
    win: Option<AppWindow>,
    stale: Rc<core::cell::Cell<bool>>,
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
            bright: 100,
            sliding: None,
            users: Vec::new(),
            space: None,
            said: String::new(),
            stale: self.stale.clone(),
            tries: 0,
        };
        view.refresh();
        let w = app::open(ctx, "Settings", view);
        *slot.borrow_mut() = Some(w.clone());
        self.win = Some(w);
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
