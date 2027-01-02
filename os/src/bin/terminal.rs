#![no_std]
#![no_main]
// Terminal: a command line on the system's glass. Commands are its own (there is no shell program yet): files in the app's private storage (`/data`), the installed
// apps, the time, and `keys`, which shows what each key sends (for trying the keyboard). The line is a `ui::TextField`: the system's keyboard comes up while it is
// typed in; Enter runs it. A hardware keyboard's up and down go through the commands typed before.
extern crate alloc;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use metallium_draw::Rect;
use metallium_draw_soft::mono_cell;
use metallium_programs::app::*;
use metallium_programs::*;
use metallium_window::os::app::{self, AppWindow, View};
use metallium_window::proto::Phase;
use metallium_window::ui::{keymap, Edit, Frame, Ink, Scroll, TextField, Theme, Touch};

/// How large the output's monospace text is (percent of the face), and how many lines and commands are kept.
const MONO: i32 = 260;
const MAX_LINES: usize = 400;
const MAX_HISTORY: usize = 50;
const KEY_UP: u32 = 103;
const KEY_DOWN: u32 = 108;

const HELP: [&str; 13] = [
    "help              this list",
    "echo TEXT         print TEXT",
    "clear             empty the screen",
    "ls [DIR]          files (in /data, the app's own)",
    "cat FILE          a file's text",
    "write FILE TEXT   make FILE hold TEXT",
    "rm FILE           remove FILE",
    "apps              the installed apps",
    "open APP          start an app",
    "date              the time (UTC)",
    "uptime            time since start",
    "keys              show each key's code (Escape ends)",
    "theme             the system's colours",
];

struct Term {
    field: TextField,
    lines: Vec<String>,
    history: Vec<String>,
    /// Where in the history up and down are (None: the line being typed).
    back: Option<usize>,
    /// `keys` is on: every key is shown, not typed.
    keys: bool,
    field_at: Rect,
    cols: usize,
    /// The system's look, as the last frame was drawn in.
    theme: Theme,
    /// The output: where it is, and how far it is scrolled (it stays at the newest line unless the user scrolls back).
    out_at: Rect,
    scroll: Scroll,
}

impl Term {
    fn out(&mut self, s: &str) {
        for line in s.split('\n') {
            // (wrapped at the screen's width)
            let chars: Vec<char> = line.chars().collect();
            if chars.is_empty() {
                self.lines.push(String::new());
            }
            for chunk in chars.chunks(self.cols.max(10)) {
                self.lines.push(chunk.iter().collect());
            }
        }
        let n = self.lines.len();
        if n > MAX_LINES {
            self.lines.drain(..n - MAX_LINES);
        }
    }

    fn run(&mut self, cmd: &str) {
        self.out(&format!("$ {cmd}"));
        let cmd = cmd.trim();
        if cmd.is_empty() {
            return;
        }
        if self.history.last().map(|s| s.as_str()) != Some(cmd) {
            self.history.push(String::from(cmd));
            if self.history.len() > MAX_HISTORY {
                self.history.remove(0);
            }
        }
        let (name, rest) = cmd.split_once(' ').map(|(a, b)| (a, b.trim())).unwrap_or((cmd, ""));
        match name {
            "help" => {
                for l in HELP {
                    self.out(l);
                }
            }
            "echo" => self.out(rest),
            "clear" => self.lines.clear(),
            "ls" => {
                let dir = if rest.is_empty() { "/data" } else { rest };
                match fs::read_dir(dir) {
                    Ok(v) if v.is_empty() => self.out("(empty)"),
                    Ok(v) => {
                        for e in v {
                            let size = fs::metadata(&format!("{}/{}", dir.trim_end_matches('/'), e.name)).map(|m| m.len).unwrap_or(0);
                            self.out(&format!("{:<28} {size}", e.name));
                        }
                    }
                    Err(e) => self.out(&format!("ls: {dir}: {e:?}")),
                }
            }
            "cat" if !rest.is_empty() => match fs::read(&path(rest)) {
                Ok(b) => self.out(&String::from_utf8_lossy(&b)),
                Err(e) => self.out(&format!("cat: {rest}: {e:?}")),
            },
            "write" => match rest.split_once(' ') {
                Some((f, text)) => match fs::write(&path(f), format!("{text}\n").as_bytes()) {
                    Ok(()) => self.out(&format!("{} bytes", text.len() + 1)),
                    Err(e) => self.out(&format!("write: {f}: {e:?}")),
                },
                None => self.out("write FILE TEXT"),
            },
            "rm" if !rest.is_empty() => match fs::remove_file(&path(rest)) {
                Ok(()) => {}
                Err(e) => self.out(&format!("rm: {rest}: {e:?}")),
            },
            "apps" => match apps::list() {
                Ok(v) => {
                    for a in v {
                        self.out(&format!("{:<16} {}", a.id, a.name));
                    }
                }
                Err(e) => self.out(&format!("apps: {e:?}")),
            },
            "open" if !rest.is_empty() => match apps::launch(rest) {
                Ok(_) => self.out(&format!("{rest} started")),
                Err(e) => self.out(&format!("open: {rest}: {e:?}")),
            },
            "date" => match time::SystemTime::now() {
                Some(t) => {
                    // (in the zone chosen in Settings, with how far that is from UTC)
                    let zone = metallium_window::clock::zone(metallium_window::clock::zone_id());
                    let s = metallium_window::clock::local(t.unix_secs() as i64) as u64;
                    let (d, r) = (s / 86400, s % 86400);
                    let (y, m, day) = civil(d as i64);
                    self.out(&format!("{y:04}-{m:02}-{day:02} {:02}:{:02}:{:02} {}", r / 3600, r / 60 % 60, r % 60, zone.label(t.unix_secs() as i64)));
                }
                None => self.out("the clock is not set"),
            },
            "uptime" => {
                let s = ticks() / 100;
                self.out(&format!("{}h {:02}m {:02}s", s / 3600, s / 60 % 60, s % 60));
            }
            "keys" => {
                self.keys = true;
                self.out("each key shows its code; Escape (or back) ends");
            }
            "theme" => {
                let t = self.theme;
                self.out(&format!("ink #{:06X}", t.ink));
                self.out(&format!("control #{:06X}  card #{:06X}", t.control, t.card));
                self.out(&format!("glass: blur {}, tint #{:06X} at {}", t.blur, t.tint, t.tint_alpha));
            }
            _ => self.out(&format!("{name}: not a command (help lists them)")),
        }
    }
}

/// A file name in the app's storage (a bare name is in `/data`).
fn path(f: &str) -> String {
    if f.starts_with('/') { String::from(f) } else { format!("/data/{f}") }
}

/// Days since 1970-01-01 as (year, month, day).
fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

impl View for Term {
    fn draw(&mut self, f: &mut Frame) {
        let c = f.content();
        let (cw, lh) = mono_cell(MONO);
        self.cols = (c.w / cw).max(10) as usize;
        let fh = 120;
        // the line at the bottom of the safe part (above the keyboard while it shows), the output above it, newest at the bottom
        self.field_at = Rect::new(c.x, c.y + c.h - fh, c.w, fh);
        let field = self.field.clone();
        f.text_field(self.field_at, &field, if self.keys { "Press keys (Escape ends)" } else { "Type a command" });
        let t = *f.theme();
        self.theme = t;
        // the output above it, in a part that scrolls (from the top of the safe part), the newest line at its bottom
        let safe = f.safe();
        self.out_at = Rect::new(c.x, safe.y, c.w, (self.field_at.y - f.margin() / 2 - safe.y).max(0));
        let out_at = self.out_at;
        let n = self.lines.len() as i32;
        // (short output sits at the bottom, by the line, as a terminal's does)
        let pad = (out_at.h - n * lh).max(0);
        let mut scroll = self.scroll;
        let lines = &self.lines;
        f.scrolled(out_at, &mut scroll, pad + n * lh, |f, top| {
            let vis = f.visible();
            let first = ((vis.y - top - pad) / lh).max(0) as usize;
            for (k, l) in lines.iter().enumerate().skip(first) {
                let y = top + pad + k as i32 * lh;
                if y > vis.bottom() {
                    break;
                }
                // (the commands typed in Magic, their output in the ink)
                let typed = l.starts_with("$ ");
                let (color, ink) = if typed { (f.magic_ink(), Ink::Primary) } else { (t.ink, Ink::Secondary) };
                let _ = f.list().mono(out_at.x, y, MONO, color, ink.alpha(&t), l);
            }
        });
        self.scroll = scroll;
    }

    fn animating(&self, now: u64) -> bool {
        self.scroll.moving(now)
    }

    fn pointer(&mut self, id: u8, phase: Phase, x: i32, y: i32) -> bool {
        // the output scrolls back; a tap on it (or anywhere) types: the line is the only thing to type in
        match self.scroll.pointer(self.out_at, id, phase, x, y, ticks()) {
            Touch::Scrolling => return true,
            Touch::Down(..) | Touch::None if phase != Phase::Up => return false,
            _ => {}
        }
        if phase == Phase::Up {
            let r = self.field_at;
            let (x, y) = if r.contains(x, y) { (x, y) } else { (r.x + r.w - 1, r.y + r.h / 2) };
            return self.field.tap(r, x, y);
        }
        false
    }

    fn key(&mut self, code: u32, down: bool, mods: u32) -> bool {
        if self.keys {
            if !down {
                return false;
            }
            if code == keymap::ESC {
                self.keys = false;
                self.out("keys: done");
                return true;
            }
            let shown = match keymap::char_of(code, mods) {
                Some(' ') => "space".to_string(),
                Some(c) => format!("'{c}'"),
                None => match code {
                    keymap::BACKSPACE => "backspace".to_string(),
                    keymap::ENTER => "enter".to_string(),
                    _ => "-".to_string(),
                },
            };
            self.out(&format!("key {code:<3} {}  {shown}", if mods & keymap::SHIFT != 0 { "shift" } else { "     " }));
            return true;
        }
        if down && (code == KEY_UP || code == KEY_DOWN) && !self.history.is_empty() {
            let n = self.history.len();
            self.back = match (code, self.back) {
                (KEY_UP, None) => Some(n - 1),
                (KEY_UP, Some(i)) => Some(i.saturating_sub(1)),
                (_, Some(i)) if i + 1 < n => Some(i + 1),
                _ => None,
            };
            let s = self.back.map(|i| self.history[i].clone()).unwrap_or_default();
            self.field.set_text(&s);
            return true;
        }
        match self.field.key(code, down, mods) {
            Edit::Ignored => false,
            Edit::Submit => {
                let cmd = String::from(self.field.text());
                self.field.clear();
                self.back = None;
                self.run(&cmd);
                // (what it printed shows: back to the newest line)
                self.scroll = Scroll::at_end();
                true
            }
            Edit::Done => {
                // (Escape or back: typing stops; tap to type again)
                true
            }
            Edit::Changed => true,
        }
    }
}

#[derive(Default)]
struct Terminal {
    win: Option<AppWindow>,
}

impl UIAbility for Terminal {
    fn on_create(&mut self, ctx: &AppContext) {
        println!("[terminal] started");
        let mut field = TextField::with_max(300);
        // (it opens ready to type in: a hardware keyboard types at once; the system keyboard comes up when the line is tapped)
        field.focus();
        let mut t = Term { field, lines: Vec::new(), history: Vec::new(), back: None, keys: false, field_at: Rect::default(), cols: 40, theme: Theme::default(), out_at: Rect::default(), scroll: Scroll::at_end() };
        t.out("MetalliumOS terminal. Type help for the commands.");
        self.win = Some(app::open(ctx, "Terminal", t));
    }
    fn on_foreground(&mut self, _ctx: &AppContext) {
        println!("[terminal] in front");
    }
}

metallium_app!(Terminal);
