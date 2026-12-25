#![no_std]
#![no_main]
// Downloads: fetches a file from a web address (http or https, redirects followed) into the app's own folder, and hands it to another app with the system's share chooser
// (a WAV to Music, a text to Notes). The only way, so far, to put a file on the phone. A file is kept whole in the data store, which takes 16 MiB at most.
extern crate alloc;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::RefCell;
use metallium_draw::{FaceId, Rect};
use metallium_programs::app::*;
use metallium_programs::fs;
use metallium_programs::io::{Read, Write};
use metallium_programs::net::*;
use metallium_programs::permissions::{self, Answer, Permission};
use metallium_programs::picker;
use metallium_programs::sync::Mutex;
use metallium_programs::time::Duration;
use metallium_programs::tls::TlsStream;
use metallium_programs::*;
use metallium_window::os::app::{self, AppWindow, View};
use metallium_window::proto::Phase;
use metallium_window::ui::{self, Frame, Ink, Menu, Scroll, TextField, Tone, Touch};

/// The most a file may be (the data store's file limit is 16 MiB).
const MAX_BYTES: u64 = 15 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Perm {
    Asking,
    Refused,
    Ready,
}

#[derive(Default)]
struct Progress {
    active: bool,
    cancel: bool,
    /// What the line under the button says.
    status: String,
    got: u64,
    total: Option<u64>,
    /// The tick when the last download ended (the view keeps drawing a moment after it).
    ended: u64,
    /// The files changed: read the folder again.
    changed: bool,
}

type Shared = Arc<Mutex<Progress>>;

struct Url {
    tls: bool,
    host: String,
    port: u16,
    path: String,
}

fn parse_url(u: &str) -> Result<Url, String> {
    let u = u.trim();
    let (tls, rest) = if let Some(r) = u.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = u.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(String::from("The address must start with http:// or https://"));
    };
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().map_err(|_| String::from("Not a port number"))?),
        None => (hostport, if tls { 443 } else { 80 }),
    };
    if host.is_empty() || host.contains(|c: char| c.is_whitespace()) || path.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return Err(String::from("Not a valid address"));
    }
    Ok(Url { tls, host: host.into(), port, path: path.into() })
}

/// A redirect's target: absolute, or a path on the same host.
fn redirect(from: &Url, loc: &str) -> Result<Url, String> {
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return parse_url(loc);
    }
    if loc.starts_with('/') {
        return Ok(Url { tls: from.tls, host: from.host.clone(), port: from.port, path: loc.into() });
    }
    Err(String::from("A redirect this app cannot follow"))
}

enum Conn {
    Tls(TlsStream),
    Tcp(TcpStream),
}

impl Conn {
    fn open(u: &Url) -> Result<Conn, String> {
        // (the name first, on its own: what went wrong with it is told in full)
        let addrs = lookup_host(&u.host).map_err(|e| format!("the name {} was not found ({e})", u.host))?;
        let a = *addrs.first().ok_or_else(|| String::from("no address"))?;
        println!("[downloads] {} is {a}", u.host);
        if u.tls {
            TlsStream::connect(&u.host, u.port, Duration::from_secs(20)).map(Conn::Tls).map_err(|e| format!("{e}"))
        } else {
            TcpStream::connect_timeout(SocketAddr::new(a, u.port), Duration::from_secs(10)).map(Conn::Tcp).map_err(|e| format!("connect: {e}"))
        }
    }
    fn write_all(&mut self, b: &[u8]) -> Result<(), String> {
        match self {
            Conn::Tls(s) => s.write_all(b).map_err(|e| format!("write: {e}")),
            Conn::Tcp(s) => s.write_all(b).map_err(|e| format!("write: {e}")),
        }
    }
    fn read(&mut self, b: &mut [u8]) -> Result<usize, String> {
        match self {
            Conn::Tls(s) => s.read(b).map_err(|e| format!("{e}")),
            Conn::Tcp(s) => s.read(b).map_err(|e| format!("{e}")),
        }
    }
    fn timeout(&mut self) {
        match self {
            Conn::Tls(s) => s.set_read_timeout(Some(Duration::from_secs(20))),
            Conn::Tcp(s) => s.set_read_timeout(Some(Duration::from_secs(20))),
        }
    }
}

/// A file name for the folder: the last part of the path, made of letters, digits and `._-`, at most 16 bytes (the share chooser's limit), keeping the extension, and not one
/// that is there already.
fn file_name(host: &str, path: &str) -> String {
    let last = path.split(['?', '#']).next().unwrap_or("").rsplit('/').next().unwrap_or("");
    // (an address that ends in a slash is named after the site)
    let last = if last.is_empty() { host } else { last };
    let clean: String = last.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect();
    let clean = if clean.trim_matches(['.', '_']).is_empty() { String::from("download") } else { clean };
    let (stem, ext) = match clean.rfind('.') {
        Some(i) if i > 0 && clean.len() - i <= 6 => (&clean[..i], &clean[i..]),
        _ => (clean.as_str(), ""),
    };
    for n in 1..100 {
        let tag = if n == 1 { String::new() } else { format!("-{n}") };
        let room = 16usize.saturating_sub(ext.len() + tag.len());
        let name = format!("{}{tag}{ext}", &stem[..stem.len().min(room)]);
        if !fs::exists(&format!("/data/{name}")) {
            return name;
        }
    }
    String::from("download")
}

fn set(p: &Shared, status: String) {
    println!("[downloads] {status}");
    p.lock().status = status;
}

fn size_text(n: u64) -> String {
    if n >= 1_048_576 {
        format!("{}.{} MB", n / 1_048_576, n % 1_048_576 * 10 / 1_048_576)
    } else if n >= 1024 {
        format!("{} KB", n / 1024)
    } else {
        format!("{n} bytes")
    }
}

/// One download, run on its own thread.
fn run(p: Shared, address: String) {
    let result = fetch(&p, &address);
    let mut g = p.lock();
    g.active = false;
    g.cancel = false;
    g.changed = true;
    g.ended = ticks();
    drop(g);
    match result {
        Ok((name, n)) => set(&p, format!("Saved {name} ({})", size_text(n))),
        Err(e) => set(&p, format!("Failed: {e}")),
    }
}

fn fetch(p: &Shared, address: &str) -> Result<(String, u64), String> {
    let mut url = parse_url(address)?;
    for hop in 0..=MAX_REDIRECTS {
        set(p, format!("Connecting to {}", url.host));
        let mut c = Conn::open(&url)?;
        let request = format!("GET {} HTTP/1.0\r\nHost: {}\r\nUser-Agent: metallium-os\r\nAccept: */*\r\nConnection: close\r\n\r\n", url.path, url.host);
        c.write_all(request.as_bytes())?;
        c.timeout();
        // the header: up to the blank line
        let mut head: Vec<u8> = Vec::new();
        let mut buf = [0u8; 4096];
        let end = loop {
            if p.lock().cancel {
                return Err(String::from("cancelled"));
            }
            let n = c.read(&mut buf)?;
            if n == 0 {
                return Err(String::from("the server closed the connection"));
            }
            head.extend_from_slice(&buf[..n]);
            if let Some(i) = head.windows(4).position(|w| w == b"\r\n\r\n") {
                break i;
            }
            if head.len() > 16 * 1024 {
                return Err(String::from("the reply's header is too long"));
            }
        };
        let text = String::from_utf8_lossy(&head[..end]).into_owned();
        let mut lines = text.lines();
        let status = lines.next().unwrap_or("");
        let code: u32 = status.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or_else(|| format!("not an HTTP reply: {status}"))?;
        let header = |name: &str| lines.clone().find_map(|l| l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case(name)).map(|(_, v)| String::from(v.trim())));
        if matches!(code, 301 | 302 | 303 | 307 | 308) {
            let loc = header("location").ok_or_else(|| String::from("a redirect without a place"))?;
            if hop == MAX_REDIRECTS {
                return Err(String::from("too many redirects"));
            }
            url = redirect(&url, &loc)?;
            continue;
        }
        if code != 200 {
            return Err(format!("the server said {}", status.trim_start_matches("HTTP/1.0 ").trim_start_matches("HTTP/1.1 ")));
        }
        let total = header("content-length").and_then(|v| v.parse::<u64>().ok());
        if total.is_some_and(|t| t > MAX_BYTES) {
            return Err(format!("the file is {} (the most is {})", size_text(total.unwrap_or(0)), size_text(MAX_BYTES)));
        }
        let name = file_name(&url.host, &url.path);
        let path = format!("/data/{name}");
        let mut file = fs::File::create(&path).map_err(|e| format!("cannot create {name}: {e:?}"))?;
        {
            let mut g = p.lock();
            g.got = 0;
            g.total = total;
        }
        set(p, format!("Downloading {name}"));
        let mut got = 0u64;
        let mut body = &head[end + 4..];
        let outcome = loop {
            if !body.is_empty() {
                if got + body.len() as u64 > MAX_BYTES {
                    break Err(format!("the file is more than {}", size_text(MAX_BYTES)));
                }
                if let Err(e) = file.write_all(body) {
                    break Err(format!("cannot write {name}: {e:?}"));
                }
                got += body.len() as u64;
                p.lock().got = got;
            }
            if p.lock().cancel {
                break Err(String::from("cancelled"));
            }
            match c.read(&mut buf) {
                Ok(0) => break Ok(()),
                Ok(n) => body = &buf[..n],
                // (a server that closes without a clean end after the data: the file is whole if the length says so)
                Err(e) => break if total == Some(got) { Ok(()) } else { Err(e) },
            }
        };
        drop(file);
        return match outcome {
            Ok(()) if total.is_some_and(|t| t != got) => {
                let _ = fs::remove_file(&path);
                Err(format!("only {} of {} arrived", size_text(got), size_text(total.unwrap_or(0))))
            }
            Ok(()) => Ok((name, got)),
            Err(e) => {
                let _ = fs::remove_file(&path);
                Err(e)
            }
        };
    }
    Err(String::from("too many redirects"))
}

fn inside(r: Rect, x: i32, y: i32) -> bool {
    r.w > 0 && x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

const FIELD_TAG: u32 = 10_000;

struct DownloadsView {
    perm: Rc<RefCell<Perm>>,
    progress: Shared,
    field: TextField,
    field_at: Rect,
    button: Rect,
    pressed: bool,
    files: Vec<(String, u64)>,
    rows: Vec<(Rect, usize)>,
    pressed_row: Option<usize>,
    list_at: Rect,
    scroll: Scroll,
    note: String,
}

impl DownloadsView {
    fn reload(&mut self) {
        let mut v: Vec<(String, u64)> = fs::read_dir("/data")
            .map(|d| d.into_iter().filter(|e| !e.is_dir).map(|e| (e.name.clone(), fs::metadata(&format!("/data/{}", e.name)).map(|m| m.len).unwrap_or(0))).collect())
            .unwrap_or_default();
        v.sort();
        self.files = v;
    }

    fn start(&mut self) {
        let mut g = self.progress.lock();
        if g.active {
            g.cancel = true;
            return;
        }
        let address = String::from(self.field.text().trim());
        if let Err(e) = parse_url(&address) {
            g.status = e;
            return;
        }
        g.active = true;
        g.cancel = false;
        g.got = 0;
        g.total = None;
        g.status = String::from("Starting");
        drop(g);
        self.field.blur();
        let p = self.progress.clone();
        // (a bigger stack than the usual 64 KiB: the TLS handshake and the buffers are on it)
        if thread::Builder::new().stack_size(512 * 1024).spawn(move || run(p, address)).is_err() {
            let mut g = self.progress.lock();
            g.active = false;
            g.status = String::from("Could not start the download");
        }
    }
}

impl View for DownloadsView {
    fn draw(&mut self, f: &mut Frame) {
        if self.progress.lock().changed {
            self.progress.lock().changed = false;
            self.reload();
        }
        let c = f.content();
        let m = f.margin();
        let top = f.title("Downloads");
        let perm = *self.perm.borrow();
        self.rows.clear();
        self.list_at = Rect::default();
        self.button = Rect::default();
        match perm {
            Perm::Asking => {
                f.text(c.x, top, FaceId::Body, Ink::Dim, "Waiting for your answer");
                return;
            }
            Perm::Refused => {
                f.text(c.x, top, FaceId::Body, Ink::Dim, "Downloads needs the network.");
                f.text(c.x, top + 60, FaceId::Body, Ink::Dim, "Allow it in Settings, Apps, Downloads.");
                return;
            }
            Perm::Ready => {}
        }
        let fh = 130;
        self.field_at = Rect::new(c.x, top, c.w, fh);
        let field = self.field.clone();
        f.text_field(self.field_at, &field, "Web address");
        let (active, got, total, status) = {
            let g = self.progress.lock();
            (g.active, g.got, g.total, g.status.clone())
        };
        let bh = 110;
        self.button = Rect::new(c.x, top + fh + m / 2, c.w, bh);
        f.button(self.button, if active { Tone::Card } else { Tone::Accent }, if active { "Cancel" } else { "Download" }, self.pressed);
        let mut y = self.button.y + bh + m / 2;
        if !status.is_empty() {
            f.text(c.x, y, FaceId::Body, Ink::Dim, &status);
            y += 56;
        }
        if active {
            let bar = Rect::new(c.x, y, c.w, 14);
            f.tile(bar, Tone::Card, false);
            let frac = match total {
                Some(t) if t > 0 => ((got * bar.w as u64) / t) as i32,
                _ => ((got / 20_000) as i32 % bar.w.max(1)).max(8),
            };
            f.tile(Rect::new(bar.x, bar.y, frac.clamp(0, bar.w), bar.h), Tone::Accent, false);
            let line = match total {
                Some(t) if t > 0 => format!("{} of {} ({}%)", size_text(got), size_text(t), got * 100 / t),
                Some(t) => format!("{} of {}", size_text(got), size_text(t)),
                None => size_text(got),
            };
            f.text(c.x, y + 24, FaceId::Caption, Ink::Dim, &line);
            y += 24 + 40;
        }
        y += m / 2;
        if !self.note.is_empty() {
            f.text(c.x, y, FaceId::Body, Ink::Dim, &self.note);
            y += 56;
        }
        if self.files.is_empty() {
            f.text(c.x, y, FaceId::Body, Ink::Dim, "No downloads yet");
            return;
        }
        let safe = f.safe();
        let rh = 120;
        let step = rh + 4;
        self.list_at = Rect::new(c.x, y, c.w, (safe.y + safe.h - y).max(0));
        let list_at = self.list_at;
        let files = self.files.clone();
        let mut rows = Vec::new();
        let mut scroll = self.scroll;
        let pressed_row = self.pressed_row;
        f.scrolled(list_at, &mut scroll, files.len() as i32 * step, |f, ytop| {
            let vis = f.visible();
            for (i, (name, len)) in files.iter().enumerate() {
                let ry = ytop + i as i32 * step;
                if ry + rh < vis.y || ry > vis.bottom() {
                    continue;
                }
                f.row(Rect::new(list_at.x, ry, list_at.w, rh), name, &size_text(*len), "", true, pressed_row == Some(i));
                rows.push((Rect::new(0, i as i32 * step, list_at.w, rh), i));
            }
        });
        self.scroll = scroll;
        self.rows = rows;
    }

    fn animating(&self, now: u64) -> bool {
        let g = self.progress.lock();
        g.active || now < g.ended + 50 || self.scroll.moving(now)
    }

    fn pointer(&mut self, id: u8, phase: Phase, x: i32, y: i32) -> bool {
        let on_button = inside(self.button, x, y);
        match phase {
            Phase::Down if on_button => {
                self.pressed = true;
                return true;
            }
            Phase::Up | Phase::Cancel if self.pressed => {
                self.pressed = false;
                if phase == Phase::Up && on_button {
                    self.start();
                }
                return true;
            }
            _ => {}
        }
        match self.scroll.pointer(self.list_at, id, phase, x, y, ticks()) {
            Touch::Scrolling => {
                self.pressed_row = None;
                true
            }
            Touch::Down(cx, cy) => {
                self.pressed_row = self.rows.iter().find(|(r, _)| r.contains(cx, cy)).map(|r| r.1);
                self.pressed_row.is_some()
            }
            Touch::Tap(cx, cy) => {
                self.pressed_row = None;
                if let Some(&(_, i)) = self.rows.iter().find(|(r, _)| r.contains(cx, cy)) {
                    self.field.tap(Rect::default(), -1, -1);
                    if let Some((name, _)) = self.files.get(i) {
                        // the system's chooser: which app gets the file
                        if picker::share(name) {
                            self.note = String::new();
                        } else {
                            self.note = String::from("No app could take that file");
                        }
                    }
                    return true;
                }
                self.field.tap(self.field_at, x, y)
            }
            Touch::None => {
                if phase == Phase::Up {
                    let had = self.pressed_row.take().is_some();
                    return self.field.tap(self.field_at, x, y) || had;
                }
                false
            }
        }
    }

    fn key(&mut self, code: u32, down: bool, mods: u32) -> bool {
        match self.field.key(code, down, mods) {
            ui::Edit::Ignored => false,
            ui::Edit::Submit => {
                self.field.blur();
                self.start();
                true
            }
            ui::Edit::Changed | ui::Edit::Done => true,
        }
    }

    fn context_menu(&mut self, x: i32, y: i32) -> Option<Menu> {
        if inside(self.field_at, x, y) {
            return Some(app::field_menu(FIELD_TAG, &self.field));
        }
        if !inside(self.list_at, x, y) {
            return None;
        }
        let (cx, cy) = (x - self.list_at.x, y - self.list_at.y + self.scroll.offset());
        let &(_, i) = self.rows.iter().find(|(r, _)| r.contains(cx, cy))?;
        Some(Menu::new(i as u32).item("Share").item("Delete"))
    }

    fn menu_chosen(&mut self, tag: u32, item: usize) -> bool {
        if tag == FIELD_TAG {
            return app::field_menu_chosen(&mut self.field, item);
        }
        let Some((name, _)) = self.files.get(tag as usize).cloned() else { return false };
        if item == 0 {
            self.note = if picker::share(&name) { String::new() } else { String::from("No app could take that file") };
        } else {
            let _ = fs::remove_file(&format!("/data/{name}"));
            self.reload();
        }
        true
    }
}

#[derive(Default)]
struct Downloads {
    win: Option<AppWindow>,
}

impl UIAbility for Downloads {
    fn on_create(&mut self, ctx: &AppContext) {
        let perm = Rc::new(RefCell::new(Perm::Asking));
        let mut field = TextField::with_max(300);
        field.set_text("https://");
        let mut view = DownloadsView {
            perm: perm.clone(),
            progress: Arc::new(Mutex::new(Progress::default())),
            field,
            field_at: Rect::default(),
            button: Rect::default(),
            pressed: false,
            files: Vec::new(),
            rows: Vec::new(),
            pressed_row: None,
            list_at: Rect::default(),
            scroll: Scroll::default(),
            note: String::new(),
        };
        view.reload();
        let win = app::open(ctx, "Downloads", view);
        self.win = Some(win.clone());
        println!("[downloads] started");
        // (the permission is asked for from the main task: the program manager knows the app by it)
        ctx.spawn(async move {
            loop {
                match permissions::request(Permission::Network) {
                    Answer::Allowed => {
                        *perm.borrow_mut() = Perm::Ready;
                        break;
                    }
                    Answer::Asking => async_rt::sleep(30).await,
                    Answer::Refused => {
                        *perm.borrow_mut() = Perm::Refused;
                        break;
                    }
                }
            }
            win.invalidate();
        });
    }
}

metallium_app!(Downloads);
