#![no_std]
#![no_main]
// Recorder: records the microphone (`metallium_programs::audio::Recorder`, 48 kHz mono) into WAV clips of up to thirty minutes, written as they are recorded, and plays them back.
// The clips are kept in `Recordings` in internal storage, which needs the photos and media permission (the program's `/data` is then the shared media folder); without it they stay
// in the app's own folder. A clip is 48 kHz mono 16-bit: thirty minutes are 165 MiB, under the data store's 256 MiB a file. The microphone needs the user's permission too; SystemUI
// shows an indicator while it is on.
extern crate alloc;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use metallium_draw::{FaceId, Rect};
use metallium_programs::app::*;
use metallium_programs::async_rt;
use metallium_programs::audio::{RecordError, Recorder, Stream};
use metallium_programs::fs::{self, File, SeekFrom};
use metallium_programs::io::{Read, Write};
use metallium_programs::permissions::{self as perm, Answer, Permission};
use metallium_programs::*;
use metallium_window::os::app::{self, AppWindow, View};
use metallium_window::proto::Phase;
use metallium_window::ui::{Frame, Ink, Menu, Scroll, Tone, Touch};

/// The rate of a saved clip: the microphone's.
const RATE: usize = 48_000;
const MAX_SECS: usize = 1800;
const HEADER: usize = 44;
/// Sound is gathered to this many bytes before it is written.
const CHUNK: usize = 8192;

#[derive(Clone, Copy)]
enum Cmd {
    Record,
    Stop,
    Play(usize),
    Delete(usize),
}

struct Clip {
    file: String,
    name: String,
    secs: u32,
}

struct Shared {
    /// Where the clips are.
    dir: &'static str,
    clips: Vec<Clip>,
    recording: bool,
    /// The clip being played, by its file name.
    playing: Option<String>,
    cmd: Option<Cmd>,
    /// Seconds recorded or played, and the level of the latest samples (0..100).
    secs: u32,
    level: u32,
    note: String,
}

fn time(secs: u32) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// `recording-007.wav` -> 7.
fn number(file: &str) -> Option<u32> {
    file.strip_prefix("recording-")?.strip_suffix(".wav")?.parse().ok()
}

/// The clips in `dir`, the newest first.
fn list(dir: &str) -> Vec<Clip> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<String> = entries.into_iter().filter(|e| !e.is_dir && e.name.ends_with(".wav")).map(|e| e.name).collect();
    files.sort_by(|a, b| number(b).cmp(&number(a)).then_with(|| a.cmp(b)));
    files
        .into_iter()
        .map(|file| {
            // (from the size, not the header: a clip whose recording was cut off still says its length)
            let path = format!("{dir}/{file}");
            let len = fs::metadata(&path).map_or(0, |m| m.len);
            // (the rate from the header: clips of an earlier version are at half of this one's)
            let mut h = [0u8; HEADER];
            let rate = File::open(&path).ok().filter(|_| len >= HEADER as u64).and_then(|mut f| f.read_exact(&mut h).ok()).map(|()| u32::from_le_bytes([h[24], h[25], h[26], h[27]]));
            let rate = rate.filter(|r| (8_000..=192_000).contains(r)).unwrap_or(RATE as u32);
            let secs = (len.saturating_sub(HEADER as u64) / (rate as u64 * 2)) as u32;
            let name = number(&file).map_or_else(|| file.clone(), |n| format!("Recording {n}"));
            Clip { file, name, secs }
        })
        .collect()
}

fn header(data: u32) -> [u8; HEADER] {
    let mut h = [0u8; HEADER];
    h[..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36 + data).to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    h[22..24].copy_from_slice(&1u16.to_le_bytes()); // mono
    h[24..28].copy_from_slice(&(RATE as u32).to_le_bytes());
    h[28..32].copy_from_slice(&(RATE as u32 * 2).to_le_bytes());
    h[32..34].copy_from_slice(&2u16.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..44].copy_from_slice(&data.to_le_bytes());
    h
}

/// A clip being recorded: its file, and what is not written yet.
struct Writing {
    mic: Recorder,
    file: File,
    pending: Vec<u8>,
    samples: usize,
    /// The second whose header is on the disk.
    headed: usize,
}

impl Writing {
    fn new(mic: Recorder, dir: &str) -> Option<Writing> {
        let _ = fs::create_dir(dir);
        let next = list(dir).iter().filter_map(|c| number(&c.file)).max().unwrap_or(0) + 1;
        let mut file = File::create(&format!("{dir}/recording-{next:03}.wav")).ok()?;
        file.write_all(&header(0)).ok()?;
        Some(Writing { mic, file, pending: Vec::with_capacity(CHUNK + 4096), samples: 0, headed: 0 })
    }

    /// Take what the microphone has; the loudest of it. `None`: it could not be written (the storage is full).
    fn take(&mut self) -> Option<u32> {
        let mut buf = [0i16; 2048];
        let mut peak = 0;
        loop {
            let n = self.mic.read(&mut buf);
            if n == 0 {
                return Some(peak * 100 / 32768);
            }
            for &s in &buf[..n] {
                peak = peak.max((s as i32).unsigned_abs());
                if self.samples < RATE * MAX_SECS {
                    self.pending.extend_from_slice(&s.to_le_bytes());
                    self.samples += 1;
                }
            }
            if self.pending.len() >= CHUNK {
                self.flush()?;
            }
        }
    }

    fn flush(&mut self) -> Option<()> {
        self.file.write_all(&self.pending).ok()?;
        self.pending.clear();
        // (the header follows every few seconds, so that a clip cut off still plays elsewhere)
        if self.samples / RATE >= self.headed + 5 {
            self.head()?;
        }
        Some(())
    }

    fn head(&mut self) -> Option<()> {
        self.headed = self.samples / RATE;
        let written = (self.samples * 2 - self.pending.len()) as u32;
        self.file.seek(SeekFrom::Start(0)).ok()?;
        self.file.write_all(&header(written)).ok()?;
        self.file.seek(SeekFrom::Start(HEADER as u64 + written as u64)).ok()?;
        Some(())
    }

    /// Stop the microphone and finish the file. `false`: the end of it is missing.
    fn finish(mut self) -> bool {
        let all = self.flush().is_some();
        let headed = self.head().is_some();
        let closed = self.file.close().is_ok();
        all && headed && closed
    }
}

/// A clip being played.
struct Playing {
    stream: Stream,
    file: File,
    buf: Vec<i16>,
    at: usize,
    sent: usize,
    rate: usize,
    ended: bool,
}

impl Playing {
    fn open(path: &str) -> Result<Playing, &'static str> {
        let mut file = File::open(path).map_err(|_| "Could not open the clip")?;
        let mut h = [0u8; HEADER];
        file.read_exact(&mut h).map_err(|_| "Could not read the clip")?;
        let rate = u32::from_le_bytes([h[24], h[25], h[26], h[27]]);
        // (only what this app writes: Music plays the rest)
        if &h[..4] != b"RIFF" || &h[36..40] != b"data" || h[22] != 1 || h[34] != 16 || !(8_000..=192_000).contains(&rate) {
            return Err("Not a clip this app can play");
        }
        let stream = Stream::open(rate, 1).map_err(|_| "Could not open the speaker")?;
        Ok(Playing { stream, file, buf: Vec::new(), at: 0, sent: 0, rate: rate as usize, ended: false })
    }

    /// Feed the speaker. `false`: the clip is over.
    fn feed(&mut self) -> bool {
        if self.at >= self.buf.len() && !self.ended {
            let mut bytes = [0u8; 4096];
            let n = self.file.read(&mut bytes).unwrap_or(0);
            self.ended = n < 2;
            self.buf.clear();
            self.buf.extend(bytes[..n].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
            self.at = 0;
        }
        if self.at < self.buf.len() {
            let k = self.stream.try_write(&self.buf[self.at..]);
            self.at += k;
            self.sent += k;
        }
        !(self.ended && self.at >= self.buf.len() && self.stream.queued() == 0)
    }

    fn secs(&self) -> u32 {
        (self.sent.saturating_sub(self.stream.queued() as usize) / self.rate) as u32
    }
}

fn say(sh: &Rc<RefCell<Shared>>, win: &AppWindow, s: &str) {
    sh.borrow_mut().note = String::from(s);
    win.invalidate();
}

async fn pump(win: AppWindow, sh: Rc<RefCell<Shared>>) {
    let mut rec: Option<Writing> = None;
    let mut play: Option<Playing> = None;
    let mut asked = false;
    loop {
        let cmd = sh.borrow_mut().cmd.take();
        let dir = sh.borrow().dir;
        let mut stop = false;
        match cmd {
            Some(Cmd::Record) if rec.is_none() => {
                play = None;
                sh.borrow_mut().playing = None;
                // the permission is asked from this (the main) task
                let a = if asked { perm::check(Permission::Microphone) } else { perm::request(Permission::Microphone) };
                asked = true;
                match a {
                    Answer::Asking => {
                        say(&sh, &win, "The microphone needs your permission");
                        sh.borrow_mut().cmd = Some(Cmd::Record);
                    }
                    Answer::Refused => say(&sh, &win, "The microphone is not allowed (Settings, Apps, Recorder)"),
                    Answer::Allowed => {
                        say(&sh, &win, "Starting the microphone...");
                        async_rt::sleep(2).await; // (let that show: the first start takes a few seconds)
                        match Recorder::open() {
                            Ok(mic) => match Writing::new(mic, dir) {
                                Some(w) => {
                                    rec = Some(w);
                                    let mut g = sh.borrow_mut();
                                    g.recording = true;
                                    g.secs = 0;
                                    g.note = String::from("Recording");
                                }
                                None => say(&sh, &win, "Could not create the file: is the storage full?"),
                            },
                            Err(RecordError::Busy) => say(&sh, &win, "Busy: something else is using the audio"),
                            Err(RecordError::NoMic) => say(&sh, &win, "No microphone available"),
                            Err(e) => say(&sh, &win, &format!("Could not record: {e:?}")),
                        }
                    }
                }
            }
            Some(Cmd::Stop) => {
                stop = true;
                if let Some(p) = play.take() {
                    p.stream.flush();
                    let mut g = sh.borrow_mut();
                    g.playing = None;
                    g.note = String::new();
                }
                win.invalidate();
            }
            Some(Cmd::Play(i)) if rec.is_none() => {
                let file = sh.borrow().clips.get(i).map(|c| c.file.clone());
                if let Some(file) = file {
                    if let Some(p) = play.take() {
                        p.stream.flush();
                    }
                    let mut g = sh.borrow_mut();
                    // (a tap on the clip that plays stops it)
                    if g.playing.take().as_ref() != Some(&file) {
                        match Playing::open(&format!("{dir}/{file}")) {
                            Ok(p) => {
                                play = Some(p);
                                g.playing = Some(file);
                                g.secs = 0;
                                g.note = String::from("Playing");
                            }
                            Err(e) => g.note = String::from(e),
                        }
                    } else {
                        g.note = String::new();
                    }
                    drop(g);
                    win.invalidate();
                }
            }
            Some(Cmd::Delete(i)) if rec.is_none() => {
                let file = sh.borrow().clips.get(i).map(|c| c.file.clone());
                if let Some(file) = file {
                    if sh.borrow().playing.as_ref() == Some(&file) {
                        play = None;
                        sh.borrow_mut().playing = None;
                    }
                    let gone = fs::remove_file(&format!("{dir}/{file}")).is_ok();
                    let clips = list(dir);
                    let mut g = sh.borrow_mut();
                    g.clips = clips;
                    g.note = String::from(if gone { "Deleted" } else { "Could not delete it" });
                    drop(g);
                    win.invalidate();
                }
            }
            _ => {}
        }
        let mut full = false;
        let mut done: Option<&str> = None;
        if let Some(w) = rec.as_mut() {
            match w.take() {
                Some(level) => {
                    let mut g = sh.borrow_mut();
                    g.level = level;
                    g.secs = (w.samples / RATE) as u32;
                }
                None => full = true,
            }
            win.invalidate();
            if full {
                done = Some("The storage is full");
            } else if !w.mic.running() {
                done = Some("The microphone stopped");
            } else if w.samples >= RATE * MAX_SECS {
                done = Some("Thirty minutes: the longest a clip can be");
            } else if stop {
                done = Some("Saved");
            }
        }
        if let (Some(why), Some(w)) = (done, rec.take_if(|_| done.is_some())) {
            println!("[recorder] clip: {} samples ({why})", w.samples);
            let whole = w.finish(); // (dropped: the microphone goes off)
            let clips = list(dir);
            let mut g = sh.borrow_mut();
            g.recording = false;
            g.level = 0;
            g.clips = clips;
            g.note = String::from(if whole || full { why } else { "Could not save all of it" });
            drop(g);
            win.invalidate();
        }
        if let Some(p) = play.as_mut() {
            let more = p.feed();
            let mut g = sh.borrow_mut();
            let secs = p.secs();
            if g.secs != secs {
                g.secs = secs;
                win.invalidate();
            }
            if !more {
                play = None;
                g.playing = None;
                g.note = String::new();
                win.invalidate();
            }
        }
        async_rt::sleep(if play.is_some() { 2 } else if rec.is_some() { 5 } else { 10 }).await;
    }
}

struct RecView {
    sh: Rc<RefCell<Shared>>,
    button: Rect,
    pressed: bool,
    list_at: Rect,
    /// The rows of the list, from its top, and each one's clip.
    rows: Vec<(Rect, usize)>,
    pressed_row: Option<usize>,
    scroll: Scroll,
}

impl View for RecView {
    fn refresh(&mut self) {
        // (clips may have been added or removed meanwhile)
        let dir = self.sh.borrow().dir;
        let clips = list(dir);
        self.sh.borrow_mut().clips = clips;
    }

    fn draw(&mut self, f: &mut Frame) {
        let c = f.content();
        let m = f.margin();
        let top = f.title("Recorder");
        let g = self.sh.borrow();
        f.text(c.x, top, FaceId::Large, Ink::Primary, &time(g.secs));
        let bar = Rect::new(c.x, top + 96, c.w, 14);
        f.progress(bar, if g.recording { g.level.min(100) * 10 } else { 0 });
        self.button = Rect::new(c.x, bar.y + bar.h + m, c.w, 130);
        f.button(self.button, if g.recording { Tone::Accent } else { Tone::Control }, if g.recording { "Stop" } else { "Record" }, self.pressed);
        let mut y = self.button.y + self.button.h + m / 2;
        f.text(c.x, y, FaceId::Body, Ink::Dim, &g.note);
        y += 56;
        f.text(c.x, y, FaceId::Caption, Ink::Dim, if g.dir == "/data" { "Kept in the app only: allow Photos and media to save to storage" } else { "Saved in Recordings, in internal storage" });
        y += 48;
        self.rows.clear();
        self.list_at = Rect::default();
        if g.clips.is_empty() {
            f.text(c.x, y, FaceId::Body, Ink::Dim, "No recordings yet");
            return;
        }
        let safe = f.safe();
        let rh = 120;
        let step = rh + 4;
        self.list_at = Rect::new(c.x, y, c.w, (safe.y + safe.h - y).max(0));
        let list_at = self.list_at;
        let pressed_row = self.pressed_row;
        let mut rows = Vec::new();
        let mut scroll = self.scroll;
        f.scrolled(list_at, &mut scroll, g.clips.len() as i32 * step, |f, ytop| {
            let vis = f.visible();
            for (i, clip) in g.clips.iter().enumerate() {
                let ry = ytop + i as i32 * step;
                if ry + rh < vis.y || ry > vis.bottom() {
                    continue;
                }
                let state = if g.playing.as_ref() == Some(&clip.file) { "Playing" } else { "" };
                f.row(Rect::new(list_at.x, ry, list_at.w, rh), &clip.name, state, &time(clip.secs), false, pressed_row == Some(i));
                rows.push((Rect::new(0, i as i32 * step, list_at.w, rh), i));
            }
        });
        self.scroll = scroll;
        self.rows = rows;
    }

    fn animating(&self, now: u64) -> bool {
        self.scroll.moving(now)
    }

    fn pointer(&mut self, id: u8, phase: Phase, x: i32, y: i32) -> bool {
        let on_button = x >= self.button.x && x < self.button.x + self.button.w && y >= self.button.y && y < self.button.y + self.button.h;
        match phase {
            Phase::Down if on_button => {
                self.pressed = true;
                return true;
            }
            Phase::Up | Phase::Cancel if self.pressed => {
                self.pressed = false;
                if phase == Phase::Up && on_button {
                    let mut g = self.sh.borrow_mut();
                    g.cmd = Some(if g.recording { Cmd::Stop } else { Cmd::Record });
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
                    self.sh.borrow_mut().cmd = Some(Cmd::Play(i));
                }
                true
            }
            Touch::None => phase == Phase::Up && self.pressed_row.take().is_some(),
        }
    }

    fn context_menu(&mut self, x: i32, y: i32) -> Option<Menu> {
        let l = self.list_at;
        if x < l.x || x >= l.x + l.w || y < l.y || y >= l.y + l.h || self.sh.borrow().recording {
            return None;
        }
        let (cx, cy) = (x - l.x, y - l.y + self.scroll.offset());
        let &(_, i) = self.rows.iter().find(|(r, _)| r.contains(cx, cy))?;
        Some(Menu::new(i as u32).item("Delete"))
    }

    fn menu_chosen(&mut self, tag: u32, _item: usize) -> bool {
        self.sh.borrow_mut().cmd = Some(Cmd::Delete(tag as usize));
        true
    }
}

#[derive(Default)]
struct RecorderApp;

impl UIAbility for RecorderApp {
    fn on_create(&mut self, ctx: &AppContext) {
        println!("[recorder] started");
        // (asked at the start: allowing it starts the app again with internal storage, which must not happen during a recording)
        let dir = if perm::request(Permission::Photos) == Answer::Allowed { "/data/Recordings" } else { "/data" };
        let sh = Rc::new(RefCell::new(Shared { dir, clips: list(dir), recording: false, playing: None, cmd: None, secs: 0, level: 0, note: String::from("Tap Record") }));
        let win = app::open(ctx, "Recorder", RecView { sh: sh.clone(), button: Rect::default(), pressed: false, list_at: Rect::default(), rows: Vec::new(), pressed_row: None, scroll: Scroll::new() });
        ctx.spawn(async move { pump(win, sh).await });
    }
}

metallium_app!(RecorderApp);
