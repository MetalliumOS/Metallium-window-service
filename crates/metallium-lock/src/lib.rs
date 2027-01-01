//! The system's lock screen, drawn by the window service itself (`metallium-lock`).
//!
//! It is not a program: the window service runs it as a client of its own, inside its own task, through the same window protocol a program uses (a
//! [`Transport`] that calls the service directly). It is the only holder of the lock-screen role, so no program can show the lock window or pretend to be the lock.
//! The lock itself is the window service's (it stays until the session service accepted a passphrase, `LOCK_VERIFY`); this draws it and takes the passphrase.
//!
//! What it shows while locked: the time, a passphrase field and the system keyboard (`metallium_window::keyboard`, drawn in the lock window: what is typed never passes
//! through another program), on glass over a blur of whatever is behind. Unlocked, the lock window has no size. The power key (or the shell's `LOCK`) locks.
//!
//! It is the login screen too ([`Lock::start_login`]): before anybody is logged in it asks for the user's name and passphrase (`op::LOGIN`), and once the session has
//! started it says welcome and goes when the desktop is there ([`Lock::desktop_ready`]).
//!
//! While the data volume is locked (before anything else: the phone's storage did not open with its own secret) it asks for the volume's passphrase
//! ([`Lock::start_volume`]; the window service sends it to the store, not the session service).
//!
//! Where nothing can be done (the data volume is damaged: it is never formatted over) it says so and takes no input ([`Lock::start_notice`]; its line may be
//! broken with `\n`).
//!
//! On a phone with no account yet it is the setup screen ([`Lock::start_setup`]): a name and the passphrase twice make the first user, the administrator
//! (`op::CREATE_USER`, which the session service takes before login only for the first account), who is then logged in as at the login screen.
//!
//! Switch user: where the caller says there is somebody to switch to ([`Lock::set_switch`]), a button under the field asks for it; the caller takes the request
//! ([`Lock::take_switch`]) and brings the next user's screen to the front (each user's session has a tty of its own, with this same screen).
//!
//! No system calls: the caller gives it the time (`now`, milliseconds since boot) and steps it ([`Lock::step`]); `tests.rs` runs it against the window service's core.
#![no_std]
extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use metallium_draw::{CommandList, FaceId, Rect};
use metallium_window::bars;
use metallium_window::keyboard::{self as kbd, Key, Layer};
use metallium_window::proto::{Event, Kind, Phase};
use metallium_window::ui::{self, keymap, Icon, Ink, Theme, Tone};
use metallium_window::{Connection, Error, Transport, Verdict, Window, User};
use metallium_window::proto::Battery;

mod form;
mod recovery;
#[cfg(test)]
mod tests;

/// The power key (Linux key code): it locks.
pub const KEY_POWER: u32 = 116;

/// The longest passphrase taken, and the longest user name.
const MAX: usize = 120;
const MAX_NAME: usize = 16;

/// What the screen says under its fields (a wrong passphrase, a wait) is written in.
const NOTE: u32 = 0xFF9A90;

/// Where a screen's parts go ([`Lock::plan`]): whether the large heading fits; the left edge and the width of everything; the heading's square's side, its title's
/// face, its top and its height; the first field's top, the fields' (and the button's) height and the room between them.
struct Plan {
    roomy: bool,
    x: i32,
    w: i32,
    side: i32,
    face: FaceId,
    y0: i32,
    head_h: i32,
    top: i32,
    fh: i32,
    gap: i32,
}

/// The one user of the device: nobody types a name, the login (and the setup, which makes this account) use this one.
pub const OWNER: &str = "computer";
/// What the screen calls that account: it is the first one made, so the phone's administrator.
const OWNER_SHOWN: &str = "Administrator";
/// The most accounts the login screen offers.
const MAX_SHOWN: usize = 6;

/// The login screen's state: the name typed, whether it is the field being typed in, and whether the login is done (the desktop is starting). Setting up (no
/// account yet), the passphrase is asked for twice: `again`, and whether that is the field being typed in.
struct Login {
    name: Vec<u8>,
    on_name: bool,
    done: bool,
    setup: bool,
    again: Vec<u8>,
    on_again: bool,
}

pub struct Lock {
    conn: Connection,
    w: Window,
    size: (i32, i32),
    locked: bool,
    /// What was typed (cleared to zeros before it is dropped).
    text: Vec<u8>,
    theme: Theme,
    layer: Layer,
    pressed: Option<usize>,
    /// A finger is down on the button under the fields.
    go_down: bool,
    /// The Delete account screen (asked for in Settings): it shows; the account was deleted (the machine restarts); Cancel was tapped (not yet taken by the
    /// caller); a finger is down on Cancel.
    remove: bool,
    removed: bool,
    remove_cancel: bool,
    cancel_down: bool,
    /// What the status and navigation bars take over the form's window (top, bottom).
    bars: (i32, i32),
    /// The accounts, as the window service last gave them (the login screen's choice when there is more than one; the names shown).
    accounts: Vec<User>,
    /// The Delete account screen is for another account (a child's, asked by the administrator), named here as it is shown; `None`: the user's own.
    remove_other: Option<String>,
    /// The lock screen's own wallpaper window (for the login screen, where the launcher has none yet), if the service gave it.
    wall: Option<Window>,
    /// The wallpaper photo's bytes (for the keyboard's lit keys), and the look its blurred copy in the lock window was made with.
    photo: Option<Vec<u8>>,
    photo_up: Option<(u8, u8, u8, u32)>,
    /// The same for the add form's window: a window draws only from its own pictures.
    form_photo_up: Option<(u8, u8, u8, u32)>,
    wall_key: Option<(u8, u8, u8, u32)>,
    /// Backspace held: its repeat is armed (the next step sets the time) and when it repeats next (milliseconds since boot).
    repeat_arm: bool,
    /// The keyboard is put away (the navigation bar's arrowhead); a tap on a field brings it back. A finger is on the arrowhead.
    kb_hidden: bool,
    down_held: bool,
    /// What the status bar shows: the time (hours, minutes) and the battery, as the machine told them.
    time: Option<(i64, i64)>,
    power: Option<Battery>,
    online: bool,
    repeat: Option<u64>,
    /// What the screen says under the field, and until when (ms) the next try is held off.
    note: String,
    wait_until: u64,
    dirty: bool,
    /// The minute last drawn (the time moves on).
    minute: u64,
    /// Before anybody is logged in: the login screen.
    login: Option<Login>,
    /// The Switch user button shows, and it was tapped (not yet taken by the caller).
    switch_shown: bool,
    switch_asked: bool,
    /// The Add user form, while it shows, and its window (made the first time).
    adding: Option<form::AddUser>,
    /// The form on its way in or out: whether it is going, and when it set off (set at the first step).
    form_move: Option<(bool, Option<u64>)>,
    form: Option<Window>,
    /// Asking for the data volume's passphrase.
    volume: bool,
    /// Only saying something (a title and a line): no fields, no keys.
    notice: Option<(&'static str, &'static str)>,
}

impl Lock {
    /// Connect to the service and make the lock window (no size: unlocked). The caller has made this client the lock screen.
    pub fn start(t: &mut dyn Transport) -> Result<Lock, Error> {
        let mut conn = Connection::connect(t)?;
        let (sw, sh) = conn.screen();
        let w = conn.create(t, Kind::Lock, (sw, sh), None)?;
        let _ = conn.set_title(t, w, "Lock screen");
        let wall = conn.create(t, Kind::Wallpaper, (0, 0), None).ok();
        if let Some(wall) = wall {
            let _ = conn.set_title(t, wall, "Login wallpaper");
        }
        let theme = conn.theme(t).unwrap_or_default();
        Ok(Lock {
            conn,
            w,
            wall,
            photo: None,
            photo_up: None,
            form_photo_up: None,
            wall_key: None,
            size: (sw as i32, sh as i32),
            locked: false,
            text: Vec::new(),
            theme,
            layer: Layer::default(),
            pressed: None,
            go_down: false,
            remove: false,
            removed: false,
            remove_cancel: false,
            cancel_down: false,
            bars: (0, 0),
            accounts: Vec::new(),
            remove_other: None,
            repeat_arm: false,
            kb_hidden: false,
            down_held: false,
            time: None,
            power: None,
            online: false,
            repeat: None,
            note: String::new(),
            wait_until: 0,
            dirty: false,
            minute: u64::MAX,
            login: None,
            switch_shown: false,
            switch_asked: false,
            adding: None,
            form_move: None,
            form: None,
            volume: false,
            notice: None,
        })
    }

    /// The login screen: the lock, asking for a name as well, shown at once (the window service starts before anybody is logged in).
    pub fn start_login(t: &mut dyn Transport, now: u64) -> Result<Lock, Error> {
        let mut l = Lock::start(t)?;
        l.login = Some(Login { name: OWNER.as_bytes().to_vec(), on_name: false, done: false, setup: false, again: Vec::new(), on_again: false });
        l.read_accounts(t);
        if let (Some(first), Some(lg)) = (l.accounts.first(), l.login.as_mut()) {
            lg.name = first.name.as_bytes().to_vec();
        }
        l.lock(t, now);
        Ok(l)
    }

    /// The storage's lock: the data volume is locked, and its passphrase opens it (then the caller goes on to the login or setup screen).
    pub fn start_volume(t: &mut dyn Transport, now: u64) -> Result<Lock, Error> {
        let mut l = Lock::start(t)?;
        l.volume = true;
        l.lock(t, now);
        Ok(l)
    }

    /// A screen that only says something (`title`, and `line` under it) and takes no input: what shows where the phone cannot go on (a damaged data volume).
    pub fn start_notice(t: &mut dyn Transport, now: u64, title: &'static str, line: &'static str) -> Result<Lock, Error> {
        let mut l = Lock::start(t)?;
        l.notice = Some((title, line));
        l.lock(t, now);
        Ok(l)
    }

    /// The setup screen: the login screen of a phone with no account yet, which makes the first one (the administrator) and logs it in.
    pub fn start_setup(t: &mut dyn Transport, now: u64) -> Result<Lock, Error> {
        let mut l = Lock::start(t)?;
        l.login = Some(Login { name: OWNER.as_bytes().to_vec(), on_name: false, done: false, setup: true, again: Vec::new(), on_again: false });
        l.lock(t, now);
        Ok(l)
    }

    fn read_accounts(&mut self, t: &mut dyn Transport) {
        let mut v = Vec::new();
        while v.len() < MAX_SHOWN {
            match self.conn.user(t, v.len() as u8) {
                Ok(Some(u)) => v.push(u),
                _ => break,
            }
        }
        if !v.is_empty() {
            self.accounts = v;
        }
    }

    /// The account this screen is about: the one chosen at the login screen, or the session's.
    fn account(&self) -> Option<&User> {
        match &self.login {
            Some(lg) => self.accounts.iter().find(|u| u.name.as_bytes() == &lg.name[..]),
            None => self.accounts.iter().find(|u| u.you),
        }
    }

    fn account_shown(&self) -> String {
        self.account().map_or_else(|| String::from(OWNER_SHOWN), User::shown_name)
    }

    /// Where the accounts to choose from are: a button for each, three to a row, over the passphrase (the login screen, where there is more than one).
    fn choices(&self) -> usize {
        match &self.login {
            Some(lg) if !lg.setup && !lg.done && !self.volume && self.notice.is_none() && self.accounts.len() > 1 => self.accounts.len(),
            _ => 0,
        }
    }

    fn choice_rect(&self, i: usize) -> Rect {
        let p = self.plan();
        let w = (p.w - 2 * p.gap) / 3;
        Rect::new(p.x + (i % 3) as i32 * (w + p.gap), p.top + (i / 3) as i32 * (p.fh + p.gap), w, p.fh)
    }

    /// The setup screen's second field, the passphrase again (under the passphrase), while setting up.
    fn again_field(&self) -> Option<Rect> {
        let (_, pass) = self.fields();
        let gap = self.plan().gap;
        self.login.as_ref().filter(|l| l.setup && !l.done).map(|_| Rect::new(pass.x, pass.bottom() + gap, pass.w, pass.h))
    }

    /// Somebody logged in at the login screen (the desktop is starting).
    pub fn logged_in(&self) -> bool {
        self.login.as_ref().is_some_and(|l| l.done)
    }

    /// Lock the session now (what the power key does): a window service built again under a session that has the screen does not know whether it was locked, so it asks for the passphrase.
    pub fn lock_now(&mut self, t: &mut dyn Transport, now: u64) {
        self.lock(t, now);
    }

    /// What the status bar shows now.
    pub fn set_status(&mut self, time: Option<(i64, i64)>, power: Option<Battery>, online: bool) {
        if (time, power, online) != (self.time, self.power, self.online) {
            (self.time, self.power, self.online) = (time, power, online);
            self.dirty = true;
        }
    }

    /// Whether the keyboard shows (fields to type in, and not put away).
    fn keys_shown(&self) -> bool {
        !(self.kb_hidden || self.notice.is_some() || self.logged_in() || self.removed)
    }

    /// Where the navigation bar's arrowhead is touched: the bar's first third.
    fn down_rect(&self) -> Rect {
        let (w, h) = self.size;
        Rect::new(0, h - bars::nav_h(h), w / 3, bars::nav_h(h))
    }

    /// The desktop of the session that logged in is on the screen: the login screen goes (it is the lock screen from now on).
    pub fn desktop_ready(&mut self, t: &mut dyn Transport) {
        if self.logged_in() {
            self.login = None;
            self.unlock(t);
        }
    }

    /// The Delete account screen: what goes is said, and the passphrase asked for; typed right, the account is deleted and the machine restarts. `false` where
    /// it cannot be shown (a login screen, a screen that is locked already).
    /// `other`: the name of another account to delete (the administrator, a child's); `None`: the user's own.
    pub fn ask_remove(&mut self, t: &mut dyn Transport, now: u64, other: Option<&str>) -> bool {
        if self.locked || self.login.is_some() || self.volume || self.notice.is_some() {
            return false;
        }
        (self.remove, self.removed, self.remove_cancel) = (true, false, false);
        self.remove_other = other.map(String::from);
        self.lock(t, now);
        true
    }

    /// Cancel was tapped on the Delete account screen (once: taking it clears it).
    pub fn take_remove_cancel(&mut self) -> bool {
        core::mem::take(&mut self.remove_cancel)
    }

    /// The Delete account screen goes (cancelled: the caller has taken the lock off the session), and the user is back where they were.
    pub fn end_remove(&mut self, t: &mut dyn Transport) {
        if self.remove && !self.removed {
            self.unlock(t);
        }
    }

    /// The line under the heading: who the account is, or what the screen asks for.
    fn subtitle(&self) -> Option<String> {
        let fixed = |s: &str| Some(String::from(s));
        if self.removed {
            fixed("The phone restarts")
        } else if self.remove {
            match &self.remove_other {
                Some(name) => Some(alloc::format!("Everything in {name}'s account is erased\nfor good. Type your passphrase.")),
                None => fixed("Everything in this account is erased\nfor good. The phone then restarts."),
            }
        } else if let Some((_, line)) = self.notice {
            fixed(line)
        } else if self.volume {
            fixed("Locked. Type its passphrase")
        } else if self.logged_in() {
            Some(self.account_shown())
        } else if self.login.as_ref().is_some_and(|lg| lg.setup) {
            fixed("Make the first user of this phone")
        } else {
            fixed("Enter your passphrase")
        }
    }

    /// The heading: the account (the login and lock screens), or what the screen is (setting up, the storage's lock, welcome, a notice).
    fn title(&self) -> String {
        String::from(match &self.login {
            _ if self.removed => "Account deleted",
            _ if self.remove => "Delete account",
            _ if self.notice.is_some() => self.notice.map_or("", |n| n.0),
            _ if self.volume => "Storage",
            Some(lg) if lg.done => "Welcome",
            Some(lg) if lg.setup => "Set up",
            Some(_) | None => return self.account_shown(),
        })
    }

    /// The symbol on the heading's square.
    fn symbol(&self) -> Icon {
        if self.notice.is_some() {
            Icon::About
        } else if self.volume {
            Icon::Lock
        } else {
            Icon::User
        }
    }

    /// What the button under the fields says.
    fn go_label(&self) -> &'static str {
        match &self.login {
            _ if self.remove => "Delete account",
            Some(lg) if lg.setup => "Create account",
            Some(_) => "Sign in",
            None => "Unlock",
        }
    }

    /// Where everything goes. The screen is laid out as a page of Settings is: from the left margin, a heading (a square of the accent with a symbol, a title and a
    /// line under it, as the account's row there, larger), the fields and the button under it at the width of that page's buttons. On a screen too short for that
    /// between its top and the keyboard, the heading is a row's size and starts at the top.
    fn plan(&self) -> Plan {
        let (w, h) = self.size;
        let f = ui::Frame::new((w as u32, h as u32), (0, 0), self.theme);
        let (m, row_h) = (f.margin(), f.row_height());
        let pad = (row_h / 5).max(12);
        let k = self.kb_rect();
        // (no fields while a notice or "Welcome" shows: the layout is still worked out for one)
        let rows = self.choices().div_ceil(3) as i32;
        let n = self.field_count().max(1) + rows;
        let lines = self.subtitle().map_or(0, |t| t.lines().count() as i32);
        let body_h = ui::measure(FaceId::Body, "Ag").1;
        let head = |roomy: bool| {
            let (side, face) = if roomy { (row_h * 6 / 5, FaceId::Large) } else { (row_h * 11 / 20, FaceId::Title) };
            (side, face, side.max(ui::measure(face, "Ag").1 + lines * (8 + body_h)))
        };
        let fh = row_h * 3 / 4;
        let (side, face, head_h) = head(true);
        let y0 = h / 7;
        let gap = m / 2;
        // (roomy: the large heading a ninth of the way down, the fields and the button, all over the keyboard)
        if y0 + head_h + m + n * fh + n * gap + fh + 16 <= k.y {
            return Plan { roomy: true, x: m + pad, w: w - 2 * (m + pad), side, face, y0, head_h, top: y0 + head_h + m, fh, gap };
        }
        let (side, face, head_h) = head(false);
        let y0 = (h / 30).max(bars::status_h(h) + 12);
        let (gap, top) = (16, y0 + head_h + 24);
        let fh = fh.min((k.y - 12 - top - (n - 1) * gap) / n).max(40);
        Plan { roomy: false, x: m + pad, w: w - 2 * (m + pad), side, face, y0, head_h, top, fh, gap }
    }

    /// The top of the screen: whether the large heading fits (see [`plan`](Self::plan)), the heading's top, and the top of what goes under it.
    fn header(&self) -> (bool, i32, i32) {
        let p = self.plan();
        (p.roomy, p.y0, p.top)
    }

    /// How many fields show: the passphrase; and the passphrase again while setting up.
    fn field_count(&self) -> i32 {
        if self.notice.is_some() || self.logged_in() || self.removed {
            return 0;
        }
        match &self.login {
            Some(lg) if lg.setup && !lg.done => 2,
            Some(_) => 1,
            None => 1,
        }
    }

    /// The fields: the name (none: the phone has one user) and the passphrase.
    fn fields(&self) -> (Option<Rect>, Rect) {
        let p = self.plan();
        let rows = self.choices().div_ceil(3) as i32;
        (None, Rect::new(p.x, p.top + rows * (p.fh + p.gap), p.w, p.fh))
    }

    /// The button under the fields (Unlock, Sign in, Create account: what Enter does), where there is room for it over the keyboard.
    fn go_rect(&self) -> Option<Rect> {
        if self.field_count() == 0 {
            return None;
        }
        let p = self.plan();
        let last = self.again_field().unwrap_or(self.fields().1);
        let mut r = Rect::new(p.x, last.bottom() + p.gap, p.w, p.fh);
        if self.remove {
            // (Cancel at its left: the two share the row)
            let half = (p.w - p.gap) / 2;
            r = Rect::new(p.x + p.w - half, r.y, half, r.h);
        }
        (r.bottom() + 8 <= self.kb_rect().y).then_some(r)
    }

    /// Cancel, on the Delete account screen: left of the button, in the same row.
    fn cancel_rect(&self) -> Option<Rect> {
        if !self.remove || self.removed {
            return None;
        }
        let p = self.plan();
        self.go_rect().map(|g| Rect::new(p.x, g.y, (p.w - p.gap) / 2, g.h))
    }

    /// Whether the Switch user button shows (the caller knows whether there is another user's screen to go to).
    /// (The lock screen has no such button any more: this does nothing, kept for the caller.)
    pub fn set_switch(&mut self, _on: bool) {}

    /// The login screen starts again (empty, on the name): its user was sent to the screen they are logged in at.
    pub fn clear_login(&mut self) {
        self.clear_input();
        self.note.clear();
        if let Some(lg) = self.login.as_mut().filter(|l| !l.done) {
            lg.name = OWNER.as_bytes().to_vec();
            lg.on_name = false;
            lg.on_again = false;
            lg.again.iter_mut().for_each(|b| *b = 0);
            lg.again.clear();
        }
        self.dirty = true;
    }

    /// Switch user was tapped (once: taking it clears it). What was typed is gone already.
    pub fn take_switch(&mut self) -> bool {
        core::mem::take(&mut self.switch_asked)
    }

    /// The Switch user button, if it shows: under the button (and the line under that), over the keyboard.
    fn switch_rect(&self) -> Option<Rect> {
        if !self.switch_shown || self.logged_in() {
            return None;
        }
        let p = self.plan();
        let k = self.kb_rect();
        let above = self.go_rect().or(self.again_field()).unwrap_or(self.fields().1);
        let y = (above.bottom() + p.gap + ui::measure(FaceId::Body, "Ag").1 + p.gap).min(k.y - p.fh - 8);
        (y > above.bottom()).then(|| Rect::new(p.x, y, p.w, p.fh))
    }

    pub fn is_locked(&self) -> bool {
        self.locked
    }

    /// Take what the service sent and draw what changed.
    pub fn step(&mut self, t: &mut dyn Transport, now: u64) {
        while let Some(e) = self.conn.next_event(t) {
            self.event(t, e, now);
        }
        self.repeat_step(t, now);
        if self.adding.is_some() {
            // (a form that is going keeps its last picture)
            if self.dirty && !self.form_going() {
                self.draw_form(t);
            }
            self.move_form(t, now);
            return;
        }
        if !self.locked {
            return;
        }
        // (a wait that has run out is not shown any more)
        if self.note.starts_with("Wrong passphrase. Wait") && now >= self.wait_until {
            self.note.clear();
            self.dirty = true;
        }
        if self.dirty {
            self.draw(t, now);
        }
    }

    /// Where the keyboard is: as wide as it is on this screen (`keyboard::width_on`), centred, a little above the bottom edge.
    fn kb_rect(&self) -> Rect {
        let (w, h) = self.size;
        let kw = kbd::width_on(w, h);
        let kh = kbd::keys_height(kw);
        // (the navigation bar lies across the bottom: the keys go above it)
        let under = if self.adding.is_some() { self.bars.1.max(bars::nav_h(h)) + 8 } else { bars::nav_h(h) + 8 };
        Rect::new((w - kw) / 2, h - kh - (h / 40).max(24).max(under), kw, kh)
    }

    /// The keys of the layer that shows, in screen coordinates.
    fn keys(&self) -> Vec<(Rect, Key)> {
        let k = self.kb_rect();
        kbd::keys(self.layer, k.w).into_iter().map(|(r, key)| (Rect::new(r.x + k.x, r.y + k.y, r.w, r.h), key)).collect()
    }

    fn draw(&mut self, t: &mut dyn Transport, now: u64) {
        let l = self.picture(t, now);
        let _ = self.conn.draw(t, self.w, &l, false);
        self.dirty = false;
    }

    /// The navigation bar over the lock window: only the arrowhead, while the keyboard shows.
    fn draw_bars(&self, l: &mut CommandList) {
        let (w, h) = self.size;
        let nav = bars::nav_h(h);
        let _ = l.fill(Rect::new(0, h - nav, w, nav), ui::PAGE);
        if self.keys_shown() {
            bars::keyboard_down(l, w, h - nav, nav, if self.down_held { self.theme.accent } else { 0xFFFFFF });
        }
    }

    /// What the lock window shows now.
    fn picture(&mut self, t: &mut dyn Transport, now: u64) -> CommandList {
        // (as an app's page is drawn: once to learn where its controls leave it open, then with the black page round those places)
        let (_, holes) = self.page(t, now, &[]);
        self.page(t, now, &holes).0
    }

    fn page(&mut self, t: &mut dyn Transport, now: u64, holes: &[Rect]) -> (CommandList, Vec<Rect>) {
        let (w, h) = self.size;
        let th = self.theme;
        self.minute = now / 60_000;
        let p = self.plan();
        let k = self.kb_rect();
        // (the toolkit's controls, over the wallpaper as an app's are: the system's look is theirs, not one of this screen's own)
        let mut f = self.frame(th);
        ui::fill_page(f.list(), Rect::new(0, 0, w, h), holes);
        // (the system's bars: the status bar, with nothing to pull down, and below, `draw_bars`)
        bars::status(&mut f, w, bars::status_h(h), self.online, self.time, self.power);
        let typing = !(self.notice.is_some() || self.logged_in() || self.removed);
        // what the screen says under its fields (a wrong passphrase, a wait): under the button; where there is no room for it there (a short screen), in the
        // heading, in place of the line under the title
        let body_h = ui::measure(FaceId::Body, "Ag").1;
        let last = self.again_field().unwrap_or(self.fields().1);
        let note_y = self.go_rect().unwrap_or(last).bottom() + p.gap;
        let note_below = self.kb_hidden || note_y + body_h + 8 <= k.y;
        // the heading: a square of the accent with the symbol, the title beside it and the line under that (as the account's row in Settings, larger)
        let sq = Rect::new(p.x, p.y0, p.side, p.side);
        // (what is in the accent here is Magic, as everywhere: the blurred wallpaper under the tint)
        let backdrop = self.backdrop(t, self.w);
        f.button(sq, Tone::Accent, "", false);
        let inset = p.side / 5;
        f.icon(Rect::new(sq.x + inset, sq.y + inset, p.side - 2 * inset, p.side - 2 * inset), self.symbol(), Ink::Primary);
        let title_h = ui::measure(p.face, "Ag").1;
        let subtitle = self.subtitle().unwrap_or_default();
        let lines: Vec<&str> = subtitle.lines().collect();
        let text_h = title_h + lines.len() as i32 * (8 + body_h);
        let tx = sq.right() + (p.side / 4).max(20);
        let ty = p.y0 + (p.head_h - text_h) / 2;
        let _ = f.list().push_clip(Rect::new(tx, p.y0, (p.x + p.w - tx).max(0), p.head_h.max(text_h) + body_h / 2));
        f.text(tx, ty, p.face, Ink::Primary, &self.title());
        if typing && !note_below && !self.note.is_empty() {
            let _ = f.list().label(tx, ty + title_h + 8, FaceId::Body, NOTE, 255, &self.note);
        } else {
            for (i, line) in lines.iter().enumerate() {
                f.text(tx, ty + title_h + 8 + i as i32 * (8 + body_h), FaceId::Body, Ink::Secondary, line);
            }
        }
        let _ = f.list().pop_clip();
        if !typing {
            // (nothing to type: no fields, no keys. After a login it is "Welcome" alone until the desktop is there: an empty field with a cursor would invite another passphrase)
            let open = f.holes().to_vec();
            let mut l = f.into_list();
            self.draw_bars(&mut l);
            return (l, open);
        }
        let (_, field) = self.fields();
        let on_again = self.login.as_ref().is_some_and(|l| l.on_again && !l.done);
        // the passphrase (and, setting up, the passphrase again): the system's text field, a dot for each character
        let again = self.again_field();
        let empty = Vec::new();
        let again_text = self.login.as_ref().map_or(&empty, |lg| &lg.again);
        for (r, text, on, hint) in [(Some(field), &self.text, !on_again, "Passphrase"), (again, again_text, on_again, "Passphrase again")] {
            let Some(r) = r else { continue };
            let l = f.list();
            // (drawn as every text field of the system is: the toolkit's body, accent edge and cursor; a dot for each character, as many as fit, the last ones)
            let inner = ui::field_body(l, &th, r, on);
            let dot = (r.h / 4).clamp(14, 26);
            let (step, cap) = (dot * 17 / 10, (inner.w / (dot * 17 / 10)).max(1));
            let n = text.len() as i32;
            let shown = n.min(cap);
            for i in 0..shown {
                let d = Rect::new(inner.x + i * step, r.y + (r.h - dot) / 2, dot, dot);
                let _ = l.fill_round(d, dot / 2, ui::field_ink(on), 255);
            }
            if text.is_empty() {
                ui::label_mid(l, inner.x, r, ui::FIELD_FACE, ui::field_hint(on), 255, hint);
            }
            if on {
                ui::field_cursor(l, &th, r, inner.x + shown * step - (step - dot) / 2);
            }
        }
        for i in 0..self.choices() {
            let u = &self.accounts[i];
            let chosen = self.account().is_some_and(|c| c.uid == u.uid);
            f.button(self.choice_rect(i), if chosen { Tone::Accent } else { Tone::Control }, &u.shown_name(), false);
        }
        if let Some(b) = self.go_rect() {
            f.button(b, Tone::Accent, self.go_label(), self.go_down);
        }
        if let Some(b) = self.cancel_rect() {
            f.button(b, Tone::Control, "Cancel", self.cancel_down);
        }
        if note_below && !self.note.is_empty() {
            let _ = f.list().label(p.x, note_y, FaceId::Body, NOTE, 255, &self.note);
        }
        if let Some(b) = self.switch_rect() {
            f.button(b, Tone::Control, "Switch user", false);
        }
        let open = f.holes().to_vec();
        let mut l = f.into_list();
        // the keys: the system's keyboard
        if !self.kb_hidden {
            let keys = self.keys();
            let pressed: Vec<usize> = self.pressed.into_iter().collect();
            // (the system's one keyboard, as SystemUI shows it: its ground across the screen from just above the keys to the bottom edge)
            let top = k.y - (w / 90).max(4);
            kbd::draw_on(&mut l, &th, self.layer, &keys, &pressed, Rect::new(0, top, w, h - top), backdrop);
        }
        self.draw_bars(&mut l);
        (l, open)
    }

    /// A frame for the lock screen's windows: over the wallpaper where there is one to be over.
    fn frame(&self, th: Theme) -> ui::Frame {
        let f = ui::Frame::new((self.size.0 as u32, self.size.1 as u32), (0, 0), th);
        if self.photo.is_some() {
            f.over_wallpaper()
        } else {
            f
        }
    }

    /// The blurred wallpaper for the keyboard's lit keys, in the lock window's pictures (made again when the look changes): the image and where it lies on the screen.
    fn backdrop(&mut self, t: &mut dyn Transport, window: Window) -> Option<(metallium_draw::ImageId, Rect)> {
        use metallium_window::photo;
        let px = self.photo.as_ref()?;
        let th = self.theme;
        let key = (th.blur, th.vibrancy, th.style, th.style_color());
        let form = window != self.w;
        if (if form { self.form_photo_up } else { self.photo_up }) != Some(key) {
            let mut img = photo::blurred(px, th.blur, self.size.0);
            photo::vivid(&mut img, th.vibrancy);
            photo::styled(&mut img, th.style, th.accent);
            self.conn.upload_image(t, window, metallium_window_proto::MAGIC_IMAGE, photo::W, photo::H, &img).ok()?;
            *(if form { &mut self.form_photo_up } else { &mut self.photo_up }) = Some(key);
        }
        let (sw, sh) = self.size;
        let (iw, ih) = if sw * photo::H >= sh * photo::W { (sw, sw * photo::H / photo::W) } else { (sh * photo::W / photo::H, sh) };
        Some((metallium_draw::ImageId(metallium_window_proto::MAGIC_IMAGE), Rect::new((sw - iw) / 2, (sh - ih) / 2, iw, ih)))
    }

    fn lock(&mut self, t: &mut dyn Transport, now: u64) {
        (self.kb_hidden, self.down_held) = (false, false);
        if self.locked {
            return;
        }
        // (the Add user form goes, with what was typed in it)
        self.close_form(t);
        self.locked = true;
        self.read_accounts(t);
        self.clear_input();
        self.note.clear();
        self.layer = Layer::default();
        let (w, h) = self.size;
        // (the look may have changed since the last time: the user's theme)
        self.theme = self.conn.theme(t).unwrap_or(self.theme);
        let mut g = self.theme.glass(0);
        // (the user's look: its glass tint and strength, its accent; the wallpaper shows through, blurred at least this much)
        g.blur = g.blur.max(3);
        let _ = g;
        let lw = self.w;
        if self.notice.is_none() {
            self.keyboard_glass(t, lw);
        }
        self.draw(t, now);
        let _ = self.conn.set_rect(t, self.w, 0, 0, w as u32, h as u32);
    }

    /// The keyboard on its own glass in window `w`, as SystemUI's is.
    fn keyboard_glass(&mut self, _t: &mut dyn Transport, _w: Window) {
        // (the keyboard is flat now, on its own ground: nothing under it to blur)
    }

    /// A finger on the keyboard: the key it lifted from (where it went down), if any.
    fn key_pointer(&mut self, t: &mut dyn Transport, phase: Phase, x: i32, y: i32) -> Option<Key> {
        // (no keys are drawn over a notice or the welcome, so none are felt either)
        if !self.keys_shown() {
            return None;
        }
        let k = self.kb_rect();
        let hit = kbd::key_at(&kbd::keys(self.layer, k.w), x - k.x, y - k.y);
        match phase {
            Phase::Down | Phase::Move => {
                if self.pressed != hit {
                    self.pressed = hit;
                    self.dirty = true;
                    // (haptic feedback as SystemUI's keyboard gives it: a short buzz as a finger goes down on a key)
                    self.repeat = None;
                    self.repeat_arm = false;
                    if hit.is_some() && phase == Phase::Down {
                        let _ = self.conn.vibrate(t, kbd::KEY_BUZZ.0, kbd::KEY_BUZZ.1);
                        // (backspace types as the finger goes down, and again while it stays, as SystemUI's keyboard does)
                        if hit.is_some_and(|i| self.keys().get(i).is_some_and(|k| k.1 == Key::Backspace)) {
                            self.repeat_arm = true;
                            return Some(Key::Backspace);
                        }
                    }
                }
                None
            }
            Phase::Up => {
                let was = self.pressed.take();
                self.dirty = true;
                self.repeat = None;
                self.repeat_arm = false;
                match (was, hit) {
                    // (backspace was typed when the finger went down)
                    (Some(i), Some(j)) if i == j && self.keys()[i].1 != Key::Backspace => Some(self.keys()[i].1),
                    _ => None,
                }
            }
            Phase::Cancel => {
                self.pressed = None;
                self.repeat = None;
                self.repeat_arm = false;
                self.dirty = true;
                None
            }
            Phase::Hover => None,
        }
    }

    /// The photo wallpaper (`w` x `h`, raw 24-bit RGB) behind the login screen: scaled to cover the screen, centred, as the home screen shows it. The glass of the lock window blurs it.
    pub fn set_photo(&mut self, t: &mut dyn Transport, w: i32, h: i32, rgb: &[u8]) -> Result<(), i64> {
        if (w, h) == (metallium_window::photo::W, metallium_window::photo::H) && rgb.len() == (w * h * 3) as usize {
            self.photo = Some(rgb.to_vec());
            self.photo_up = None;
            self.form_photo_up = None;
            // (the lock's picture was drawn before there was a photo: without this its Magic waits for something else to change)
            self.dirty = true;
        }
        self.wall_key = None;
        self.draw_wall(t)
    }

    /// The login screen's wallpaper as the look has it (blurred, vivid, styled), as the home screen draws its own: made again when the look changed.
    fn draw_wall(&mut self, t: &mut dyn Transport) -> Result<(), i64> {
        use metallium_window::photo;
        let Some(wall) = self.wall else { return Err(-1000) };
        self.theme = self.conn.theme(t).unwrap_or(self.theme);
        let th = self.theme;
        let key = (th.blur, th.vibrancy, th.style, th.style_color());
        if self.wall_key == Some(key) {
            return Ok(());
        }
        let (sw, sh) = self.size;
        let (w, h) = (photo::W, photo::H);
        let Some(px) = self.photo.as_ref() else { return Err(-1000) };
        let mut img = photo::blurred(px, th.blur, sw);
        photo::vivid(&mut img, th.vibrancy);
        photo::styled(&mut img, th.style, th.accent);
        self.conn.upload_image(t, wall, 1, w, h, &img).map_err(|e| e.0)?;
        let (iw, ih) = if sw * h >= sh * w { (sw, sw * h / w) } else { (sh * w / h, sh) };
        let mut l = CommandList::new();
        let _ = l.gradient_v(Rect::new(0, 0, sw, sh), 0x0B0F2A, 0x05060F);
        let _ = l.push_clip(Rect::new(0, 0, sw, sh));
        let _ = l.blit_scaled(metallium_draw::ImageId(1), Rect::new((sw - iw) / 2, (sh - ih) / 2, iw, ih), 0, 255);
        let _ = l.pop_clip();
        self.conn.draw(t, wall, &l, false).map_err(|e| e.0)?;
        self.wall_key = Some(key);
        Ok(())
    }

    /// Backspace held: the first repeat after `REPEAT_AFTER_MS`, then one every `REPEAT_EVERY_MS`, while the finger stays on the key.
    fn repeat_step(&mut self, t: &mut dyn Transport, now: u64) {
        if self.repeat_arm {
            self.repeat_arm = false;
            self.repeat = Some(now + kbd::REPEAT_AFTER_MS);
        }
        let Some(at) = self.repeat else { return };
        if now < at {
            return;
        }
        if self.pressed.is_some_and(|i| self.keys().get(i).is_some_and(|k| k.1 == Key::Backspace)) {
            self.repeat = Some(now + kbd::REPEAT_EVERY_MS);
            if self.adding.is_some() {
                self.form_key(t, Key::Backspace);
            } else {
                self.key(t, Key::Backspace, now);
            }
        } else {
            self.repeat = None;
        }
    }

    fn unlock(&mut self, t: &mut dyn Transport) {
        self.locked = false;
        (self.remove, self.go_down, self.cancel_down) = (false, false, false);
        self.note.clear();
        self.clear_input();
        self.pressed = None;
        let _ = self.conn.set_rect(t, self.w, 0, 0, 0, 0);
        let _ = self.conn.clear_glass(t, self.w, 0);
        let _ = self.conn.clear_glass(t, self.w, 1);
        let _ = self.conn.draw(t, self.w, &CommandList::new(), false);
    }

    fn clear_input(&mut self) {
        self.text.iter_mut().for_each(|b| *b = 0);
        self.text.clear();
    }

    fn submit(&mut self, t: &mut dyn Transport, now: u64) {
        if self.text.is_empty() {
            return;
        }
        if now < self.wait_until {
            self.note = alloc::format!("Try again in {} s", (self.wait_until - now) / 1000 + 1);
            self.dirty = true;
            return;
        }
        // (deleting an account with many files takes a while: the screen says what it is doing meanwhile)
        self.note = String::from(if self.remove { "Deleting. This can take a minute." } else { "Checking..." });
        self.draw(t, now);
        let verdict = if self.remove { self.conn.remove_confirm(t, self.w, &self.text) } else { self.conn.lock_verify(t, self.w, &self.text) };
        self.clear_input();
        match verdict {
            // (another account's is gone: back to where the user was, as after Cancel)
            Ok(()) if self.remove && self.remove_other.is_some() => self.remove_cancel = true,
            // (deleted: this screen says so until the machine restarts)
            Ok(()) if self.remove => {
                self.removed = true;
                self.note.clear();
                self.dirty = true;
            }
            Ok(()) => self.unlock(t),
            Err(Verdict::Wrong(wait_ms)) => {
                self.wait_until = now + wait_ms;
                self.note = if wait_ms > 0 { alloc::format!("Wrong passphrase. Wait {} s", wait_ms / 1000 + 1) } else { String::from("Wrong passphrase") };
                self.dirty = true;
            }
            Err(_) => {
                self.note = String::from("Cannot check the passphrase");
                self.dirty = true;
            }
        }
    }

    fn push(&mut self, c: u8) {
        match self.login.as_mut() {
            Some(lg) if lg.done => {}
            Some(lg) if lg.on_name => {
                // (a user name is lower case)
                if lg.name.len() < MAX_NAME {
                    lg.name.push(if lg.setup { c.to_ascii_lowercase() } else { c });
                }
            }
            Some(lg) if lg.on_again => {
                if lg.again.len() < MAX {
                    lg.again.push(c);
                }
            }
            _ => {
                if self.text.len() < MAX {
                    self.text.push(c);
                }
            }
        }
    }

    fn backspace(&mut self) {
        match self.login.as_mut() {
            Some(lg) if lg.on_name && !lg.done => {
                lg.name.pop();
            }
            Some(lg) if lg.on_again && !lg.done => {
                if let Some(b) = lg.again.last_mut() {
                    *b = 0;
                }
                lg.again.pop();
            }
            _ => {
                if let Some(b) = self.text.last_mut() {
                    *b = 0;
                }
                self.text.pop();
            }
        }
    }

    /// Enter: from the name to the passphrase; on the passphrase, unlock or log in.
    fn enter(&mut self, t: &mut dyn Transport, now: u64) {
        match self.login.as_mut() {
            Some(lg) if lg.done => {}
            Some(lg) if lg.on_name => {
                if !lg.name.is_empty() {
                    lg.on_name = false;
                    self.dirty = true;
                }
            }
            Some(lg) if lg.setup && !lg.on_again => {
                if !self.text.is_empty() {
                    lg.on_again = true;
                    self.dirty = true;
                }
            }
            Some(lg) if lg.setup => self.submit_setup(t, now),
            Some(_) => self.submit_login(t, now),
            None => self.submit(t, now),
        }
    }

    fn submit_login(&mut self, t: &mut dyn Transport, now: u64) {
        let Some(name) = self.login.as_ref().map(|l| l.name.clone()) else { return };
        if self.text.is_empty() || name.is_empty() {
            return;
        }
        if now < self.wait_until {
            self.note = alloc::format!("Try again in {} s", (self.wait_until - now) / 1000 + 1);
            self.dirty = true;
            return;
        }
        self.note = String::from("Logging in...");
        self.draw(t, now);
        let verdict = self.conn.login(t, self.w, &name, &self.text);
        self.clear_input();
        match verdict {
            Ok(()) => {
                if let Some(lg) = self.login.as_mut() {
                    lg.done = true;
                }
                self.note.clear();
            }
            Err(Verdict::Wrong(wait_ms)) => {
                self.wait_until = now + wait_ms;
                self.note = if wait_ms > 0 { alloc::format!("Wrong passphrase. Wait {} s", wait_ms / 1000 + 1) } else { String::from("Wrong passphrase") };
            }
            Err(Verdict::LoggedIn) => {
                self.note = String::from("Already logged in");
            }
            Err(Verdict::Failed) => self.note = String::from("Cannot log in"),
        }
        self.dirty = true;
    }

    /// Setting up: the first user is made with the name and passphrase typed (the same twice), then logged in.
    fn submit_setup(&mut self, t: &mut dyn Transport, now: u64) {
        let Some(lg) = self.login.as_mut() else { return };
        let problem = if !form::valid_name(&lg.name) {
            Some((0, "Name: small letters, digits, - or _"))
        } else if self.text.is_empty() {
            Some((1, "Choose a passphrase"))
        } else if self.text != lg.again {
            Some((2, "The passphrases differ"))
        } else {
            None
        };
        if let Some((f, p)) = problem {
            self.note = String::from(p);
            lg.on_name = f == 0;
            lg.on_again = f == 2;
            if f == 2 {
                // (both again, as on a phone)
                lg.again.iter_mut().for_each(|b| *b = 0);
                lg.again.clear();
                lg.on_again = false;
                self.clear_input();
            }
            self.dirty = true;
            return;
        }
        let name = lg.name.clone();
        self.note = String::from("Setting up...");
        self.draw(t, now);
        let made = self.conn.create_user(t, self.w, &name, &self.text);
        let verdict = made.map(|_| self.conn.login(t, self.w, &name, &self.text));
        self.clear_input();
        let Some(lg) = self.login.as_mut() else { return };
        lg.again.iter_mut().for_each(|b| *b = 0);
        lg.again.clear();
        lg.on_again = false;
        self.note.clear();
        match verdict {
            Ok(Ok(())) => {
                lg.done = true;
                lg.setup = false;
            }
            // (made, but not logged in: the login screen, for that user)
            Ok(Err(_)) => {
                lg.setup = false;
                self.note = String::from("Set up. Log in to go on");
            }
            Err(e) => {
                self.note = String::from(match e {
                    x if x == metallium_window::proto::E_EXIST => "That name is taken",
                    x if x == metallium_window::proto::E_INVAL => "That name is not allowed",
                    _ => "The user could not be made",
                });
            }
        }
        self.dirty = true;
    }

    fn key(&mut self, t: &mut dyn Transport, k: Key, now: u64) {
        self.note.clear();
        match k {
            Key::Char(c) => {
                let c = if self.layer.shift && !self.layer.symbols { c.to_ascii_uppercase() } else { c };
                if c.is_ascii() {
                    self.push(c as u8);
                }
            }
            Key::Space => self.push(b' '),
            Key::Backspace => self.backspace(),
            Key::Enter => return self.enter(t, now),
            Key::Shift | Key::Symbols(_) | Key::More(_) => {}
        }
        // (a capital is for one letter, as on a phone; the page keys change the layer)
        self.layer = kbd::press(self.layer, k).1;
        self.dirty = true;
    }

    fn event(&mut self, t: &mut dyn Transport, e: Event, now: u64) {
        if self.notice.is_some() {
            return;
        }
        let form = self.form.map(|f| f.0);
        match e {
            // the Add user form's window
            // (the bars' sizes; and back, home or recents, which close it)
            Event::Configure { window, state, .. } if Some(window) == form => {
                // (told again as it moves: only a change of the bars is a change of the picture)
                let bars = (((state >> 8) & 0xFFF) as i32, ((state >> 20) & 0xFFF) as i32);
                self.dirty |= bars != self.bars;
                self.bars = bars;
            }
            Event::Close { window } if Some(window) == form => self.leave_form(),
            Event::Pointer { window, phase, x, y, .. } if self.adding_user() && Some(window) == form => self.form_pointer(t, phase, x, y),
            Event::Key { window, code, down: true, mods } if self.adding_user() && Some(window) == form => match code {
                keymap::ENTER => self.form_key(t, Key::Enter),
                keymap::BACKSPACE => self.form_key(t, Key::Backspace),
                c => {
                    if let Some(ch) = keymap::char_of(c, mods).filter(|ch| ch.is_ascii() && !ch.is_ascii_control()) {
                        self.form_key(t, Key::Char(ch));
                    }
                }
            },
            // (the power key on the Delete account screen: that is over, and this is the lock screen)
            Event::Key { code, down: true, .. } if code == KEY_POWER && self.remove && !self.removed => {
                self.remove = false;
                self.clear_input();
                self.note.clear();
                self.dirty = true;
            }
            Event::Key { code, down: true, .. } if code == KEY_POWER && !self.locked => self.lock(t, now),
            // (the session is locked but this lock is not: the window service kept the lock while the lock screen was gone, and tells it so)
            Event::Configure { state, .. } if state & 8 != 0 && !self.locked => self.lock(t, now),
            Event::Key { code, down: true, mods, .. } if self.locked => match code {
                keymap::ENTER => self.enter(t, now),
                keymap::BACKSPACE => self.key(t, Key::Backspace, now),
                c => {
                    if let Some(ch) = keymap::char_of(c, mods).filter(|ch| ch.is_ascii() && !ch.is_ascii_control()) {
                        self.note.clear();
                        self.push(ch as u8);
                        self.dirty = true;
                    }
                }
            },
            // the navigation bar's arrowhead: the keyboard goes
            Event::Pointer { phase, x, y, .. } if self.locked && self.pressed.is_none() && self.keys_shown() && (self.down_held || phase == Phase::Down && self.down_rect().contains(x, y)) => {
                match phase {
                    Phase::Down => self.down_held = true,
                    Phase::Up | Phase::Cancel => {
                        self.down_held = false;
                        self.kb_hidden = phase == Phase::Up && self.down_rect().contains(x, y);
                    }
                    _ => {}
                }
                self.dirty = true;
            }
            // Cancel, on the Delete account screen
            Event::Pointer { phase, x, y, .. } if self.locked && self.pressed.is_none() && (self.cancel_down || phase == Phase::Down) && self.cancel_rect().is_some_and(|r| self.cancel_down || r.contains(x, y)) => {
                let on = self.cancel_rect().is_some_and(|r| r.contains(x, y));
                match phase {
                    Phase::Down => self.cancel_down = true,
                    Phase::Up | Phase::Cancel => {
                        self.cancel_down = false;
                        if phase == Phase::Up && on {
                            self.clear_input();
                            self.remove_cancel = true;
                        }
                    }
                    _ => {}
                }
                self.dirty = true;
            }
            // the button under the fields: what Enter does, when the finger lifts on it
            Event::Pointer { phase, x, y, .. } if self.locked && self.pressed.is_none() && (self.go_down || phase == Phase::Down) && self.go_rect().is_some_and(|r| self.go_down || r.contains(x, y)) => {
                let on = self.go_rect().is_some_and(|r| r.contains(x, y));
                match phase {
                    Phase::Down => self.go_down = true,
                    Phase::Up | Phase::Cancel => {
                        self.go_down = false;
                        if phase == Phase::Up && on {
                            self.enter(t, now);
                        }
                    }
                    _ => {}
                }
                self.dirty = true;
            }
            Event::Pointer { phase: Phase::Up, x, y, .. } if self.locked && self.pressed.is_none() && (0..self.choices()).any(|i| self.choice_rect(i).contains(x, y)) => {
                // another account chosen: what was typed goes
                if let Some(u) = (0..self.choices()).find(|&i| self.choice_rect(i).contains(x, y)).and_then(|i| self.accounts.get(i)) {
                    let name = u.name.as_bytes().to_vec();
                    self.clear_input();
                    self.note.clear();
                    if let Some(lg) = self.login.as_mut() {
                        lg.name = name;
                    }
                    self.dirty = true;
                }
            }
            Event::Pointer { phase: Phase::Up, x, y, .. } if self.locked && self.pressed.is_none() && self.switch_rect().is_some_and(|r| r.contains(x, y)) => {
                // Switch user: what was typed goes, and the caller brings the next user's screen to the front (this one stays locked behind it)
                self.clear_input();
                if let Some(lg) = self.login.as_mut() {
                    lg.name = OWNER.as_bytes().to_vec();
                    lg.on_name = false;
                }
                self.note.clear();
                self.switch_asked = true;
                self.dirty = true;
            }
            Event::Pointer { phase: Phase::Up, x, y, .. } if self.locked && self.pressed.is_none() && self.login.as_ref().is_none_or(|l| !l.done) => {
                // (a tap on a field of the login screen, or on the lock screen's passphrase field: type in it)
                let (name, pass) = self.fields();
                let again = self.again_field();
                let to = if name.is_some_and(|r| r.contains(x, y)) {
                    Some((true, false))
                } else if pass.contains(x, y) {
                    Some((false, false))
                } else if again.is_some_and(|r| r.contains(x, y)) {
                    Some((false, true))
                } else {
                    None
                };
                if let Some((on_name, on_again)) = to {
                    if let Some(lg) = self.login.as_mut() {
                        lg.on_name = on_name;
                        lg.on_again = on_again;
                    }
                    self.kb_hidden = false;
                    self.dirty = true;
                }
            }
            Event::Pointer { phase, x, y, .. } if self.locked => {
                if let Some(key) = self.key_pointer(t, phase, x, y) {
                    self.key(t, key, now);
                }
            }
            _ => {}
        }
    }
}
