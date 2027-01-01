#![no_std]
#![no_main]
// Music: plays the WAV files of its own folder (8 or 16 bit, mono or stereo, 8 to 192 kHz) and two tunes it makes itself, through the audio service (`metallium_programs::audio`).
// The player's own task feeds the stream while the window draws; play, pause, previous, next, a progress bar to touch (a seek), and this app's own volume (the system volume
// is the volume keys' and Settings').
extern crate alloc;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use metallium_draw::{FaceId, Rect};
use metallium_programs::app::*;
use metallium_programs::async_rt;
use metallium_programs::audio::Stream;
use metallium_programs::fs::{self, SeekFrom};
use metallium_programs::io::Read;
use metallium_programs::*;
use metallium_window::os::app::{self, AppWindow, View};
use metallium_window::proto::Phase;
use metallium_window::ui::{self, Frame, Ink, Tone};

/// A sine from the phase (0..65536 a cycle) as -32768..=32767: two parabolas.
fn sine(phase: u32) -> i32 {
    let p = phase & 0xFFFF;
    let t = (p & 0x7FFF) as i64;
    let y = (t * (32768 - t) >> 13) as i32;
    if p < 0x8000 { y.min(32767) } else { -y.min(32767) }
}

fn phase_of(frame: u64, hz: u64, rate: u64) -> u32 {
    (frame * hz * 65536 / rate) as u32
}

// ---- the two tunes the app makes (48 kHz stereo) ----

const RATE: u32 = 48_000;
/// An arpeggio: 64 notes of a quarter second over four chords, 16 s.
const NOTE: u64 = 12_000;
const ARP_FRAMES: u64 = 64 * NOTE;
const ARP: [[u64; 4]; 4] = [[262, 330, 392, 523], [220, 262, 330, 440], [175, 220, 262, 349], [196, 247, 294, 392]];
/// A slow pad: four chords of five seconds, each swelling in and out, 20 s.
const PAD_SEG: u64 = 240_000;
const PAD_FRAMES: u64 = 4 * PAD_SEG;
const PAD: [[u64; 4]; 4] = [[131, 165, 196, 247], [110, 131, 165, 196], [87, 131, 175, 220], [98, 147, 196, 247]];

fn arp(frame: u64) -> [i16; 2] {
    let (note, local) = (frame / NOTE, frame % NOTE);
    let chord = ((note / 8) % 4) as usize;
    let idx = [0usize, 1, 2, 3, 2, 1, 2, 3][(note % 8) as usize];
    let f = ARP[chord][idx];
    let attack = (local * 1000 / 240).min(1000) as i32;
    let decay = 1000 - (local * 800 / NOTE) as i32;
    let env = attack * decay / 1000;
    let p = phase_of(local, f, RATE as u64);
    let s = (sine(p) + sine(p.wrapping_mul(2)) / 4) * 6 / 10;
    let s = s * env / 1000;
    [s as i16, (s * (700 + 100 * idx as i32) / 1000) as i16]
}

fn pad(frame: u64) -> [i16; 2] {
    let (seg, local) = ((frame / PAD_SEG) as usize % 4, frame % PAD_SEG);
    let edge = local.min(PAD_SEG - 1 - local).min(48_000) as i64;
    let fade = (edge * 1000 / 48_000) as i32;
    let fade = fade * fade * (3000 - 2 * fade) / 1_000_000;
    let (mut l, mut r) = (0i32, 0i32);
    for &f in &PAD[seg] {
        l += sine(phase_of(local, f, RATE as u64)) / 4;
        r += sine(phase_of(local, f * 1001 / 1000, RATE as u64)) / 4;
    }
    [(l * 7 / 10 * fade / 1000) as i16, (r * 7 / 10 * fade / 1000) as i16]
}

// ---- what can be played ----

#[derive(Clone)]
enum Src {
    Demo(u8),
    Wav(String),
}

#[derive(Clone)]
struct Track {
    name: String,
    src: Src,
}

/// What is being read: a tune made on the spot, or a WAV file read a piece at a time.
enum Source {
    Demo { which: u8, pos: u64 },
    Wav { file: fs::File, data_off: u64, bpf: u64, bits: u16, ch: u16, rate: u32, frames: u64, pos: u64 },
}

impl Source {
    fn open(t: &Track) -> Result<Source, &'static str> {
        match &t.src {
            Src::Demo(n) => Ok(Source::Demo { which: *n, pos: 0 }),
            Src::Wav(path) => {
                let mut file = fs::File::open(path).map_err(|_| "Could not open the file")?;
                let mut head = [0u8; 4096];
                let n = file.read(&mut head).map_err(|_| "Could not read the file")?;
                let (ch, rate, bits, off, len) = parse_wav(&head[..n]).ok_or("Not a WAV file this player takes (8 or 16 bit PCM)")?;
                let bpf = ch as u64 * (bits as u64 / 8);
                let size = fs::metadata(path).map(|m| m.len).unwrap_or(0);
                let len = if len == 0 || off + len > size { size.saturating_sub(off) } else { len };
                file.seek(SeekFrom::Start(off)).map_err(|_| "Could not read the file")?;
                Ok(Source::Wav { file, data_off: off, bpf, bits, ch, rate, frames: len / bpf, pos: 0 })
            }
        }
    }

    fn rate(&self) -> u32 {
        match self {
            Source::Demo { .. } => RATE,
            Source::Wav { rate, .. } => *rate,
        }
    }

    fn channels(&self) -> u16 {
        match self {
            Source::Demo { .. } => 2,
            Source::Wav { ch, .. } => *ch,
        }
    }

    fn total(&self) -> u64 {
        match self {
            Source::Demo { which, .. } => if *which == 0 { ARP_FRAMES } else { PAD_FRAMES },
            Source::Wav { frames, .. } => *frames,
        }
    }

    fn pos(&self) -> u64 {
        match self {
            Source::Demo { pos, .. } | Source::Wav { pos, .. } => *pos,
        }
    }

    fn seek(&mut self, frame: u64) {
        let frame = frame.min(self.total());
        match self {
            Source::Demo { pos, .. } => *pos = frame,
            Source::Wav { file, data_off, bpf, pos, .. } => {
                *pos = frame;
                let _ = file.seek(SeekFrom::Start(*data_off + frame * *bpf));
            }
        }
    }

    /// The next piece (up to `max` frames, interleaved samples in `out`); the number of frames, 0 at the end.
    fn read(&mut self, out: &mut Vec<i16>, max: usize) -> usize {
        out.clear();
        let total = self.total();
        match self {
            Source::Demo { which, pos } => {
                let n = (max as u64).min(total - (*pos).min(total)) as usize;
                for i in 0..n as u64 {
                    let f = if *which == 0 { arp(*pos + i) } else { pad(*pos + i) };
                    out.push(f[0]);
                    out.push(f[1]);
                }
                *pos += n as u64;
                n
            }
            Source::Wav { file, bpf, bits, pos, .. } => {
                let want = (max as u64).min(total - (*pos).min(total)) as usize;
                let mut bytes = alloc::vec![0u8; want * *bpf as usize];
                let mut got = 0;
                while got < bytes.len() {
                    match file.read(&mut bytes[got..]) {
                        Ok(0) | Err(_) => break,
                        Ok(k) => got += k,
                    }
                }
                let frames = got / *bpf as usize;
                let samples = frames * (*bpf as usize / (*bits as usize / 8));
                if *bits == 16 {
                    out.extend(bytes[..samples * 2].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
                } else {
                    out.extend(bytes[..samples].iter().map(|&b| (b as i16 - 128) << 8));
                }
                *pos += frames as u64;
                frames
            }
        }
    }
}

/// A WAV file's format: (channels, rate, bits, where the sound starts, how long it is in bytes) for 8 or 16 bit PCM, mono or stereo.
fn parse_wav(h: &[u8]) -> Option<(u16, u32, u16, u64, u64)> {
    if h.len() < 12 || &h[0..4] != b"RIFF" || &h[8..12] != b"WAVE" {
        return None;
    }
    let u16_at = |i: usize| u16::from_le_bytes([h[i], h[i + 1]]);
    let u32_at = |i: usize| u32::from_le_bytes([h[i], h[i + 1], h[i + 2], h[i + 3]]);
    let mut fmt = None;
    let mut at = 12;
    while at + 8 <= h.len() {
        let size = u32_at(at + 4) as usize;
        match &h[at..at + 4] {
            b"fmt " if at + 24 <= h.len() => fmt = Some((u16_at(at + 8), u16_at(at + 10), u32_at(at + 12), u16_at(at + 22))),
            b"data" => {
                let (tag, ch, rate, bits) = fmt?;
                let ok = tag == 1 && (ch == 1 || ch == 2) && (bits == 8 || bits == 16) && (8_000..=192_000).contains(&rate);
                return ok.then_some((ch, rate, bits, at as u64 + 8, size as u64));
            }
            _ => {}
        }
        at += 8 + size + (size & 1);
    }
    None
}

fn list_tracks() -> Vec<Track> {
    let mut v = alloc::vec![Track { name: String::from("Demo: arpeggio"), src: Src::Demo(0) }, Track { name: String::from("Demo: slow pad"), src: Src::Demo(1) }];
    let mut files: Vec<String> = fs::read_dir("/data").map(|d| d.into_iter().filter(|e| !e.is_dir && (e.name.ends_with(".wav") || e.name.ends_with(".WAV"))).map(|e| e.name).collect()).unwrap_or_default();
    files.sort();
    for n in files {
        v.push(Track { name: n.clone(), src: Src::Wav(format!("/data/{n}")) });
    }
    v
}

// ---- the player ----

#[derive(Clone, Copy, PartialEq, Eq)]
enum St {
    Stopped,
    Playing,
    Paused,
}

#[derive(Clone, Copy)]
enum Cmd {
    Play(usize),
    Toggle,
    Next,
    Prev,
    /// To this many ten thousandths of the track.
    Seek(u16),
    Vol(i32),
}

struct Shared {
    tracks: Vec<Track>,
    cur: usize,
    st: St,
    /// Where the player is and how long the track is, in seconds.
    at: u32,
    len: u32,
    /// Where the player is, in ten thousandths of the track.
    pos: u16,
    vol: u32,
    cmd: Option<Cmd>,
    note: String,
}

/// The player's task: reads commands, feeds the stream, keeps the clock.
async fn pump(win: AppWindow, sh: Rc<RefCell<Shared>>) {
    let mut stream: Option<Stream> = None;
    let mut source: Option<Source> = None;
    let mut buf: Vec<i16> = Vec::new();
    let mut at = 0usize;
    let mut ended = false;
    let mut tick = 0u32;
    let mut shown_at = 0u64;
    loop {
        let cmd = sh.borrow_mut().cmd.take();
        if let Some(c) = cmd {
            let n = sh.borrow().tracks.len();
            let mut start: Option<usize> = None;
            match c {
                Cmd::Play(i) => start = Some(i),
                Cmd::Next => start = Some((sh.borrow().cur + 1) % n.max(1)),
                Cmd::Prev => start = Some((sh.borrow().cur + n.max(1) - 1) % n.max(1)),
                Cmd::Toggle => {
                    let st = sh.borrow().st;
                    match st {
                        St::Playing => {
                            // (what is queued is thrown away; the clock goes back by it, so that playing again starts where the sound stopped)
                            if let (Some(s), Some(src)) = (stream.as_ref(), source.as_mut()) {
                                let back = s.queued() as u64 * src.rate() as u64 / 48_000;
                                let unsent = (buf.len() - at) as u64 / src.channels() as u64;
                                s.flush();
                                src.seek(src.pos().saturating_sub(back + unsent));
                                buf.clear();
                                at = 0;
                            }
                            sh.borrow_mut().st = St::Paused;
                        }
                        St::Paused => sh.borrow_mut().st = St::Playing,
                        St::Stopped => start = Some(sh.borrow().cur),
                    }
                }
                Cmd::Seek(k) => {
                    if let (Some(s), Some(src)) = (stream.as_ref(), source.as_mut()) {
                        s.flush();
                        src.seek(src.total() * k as u64 / 10_000);
                        buf.clear();
                        at = 0;
                        ended = false;
                    }
                }
                Cmd::Vol(d) => {
                    let mut g = sh.borrow_mut();
                    g.vol = (g.vol as i32 + d).clamp(0, 100) as u32;
                    if let Some(s) = stream.as_ref() {
                        s.set_volume(g.vol);
                    }
                }
            }
            if let Some(i) = start {
                // (a new track: the old stream goes, a new one opens at the track's own format)
                stream = None;
                source = None;
                buf.clear();
                at = 0;
                ended = false;
                let track = sh.borrow().tracks.get(i).cloned();
                match track.map(|t| Source::open(&t)) {
                    Some(Ok(src)) => match Stream::open(src.rate(), src.channels()) {
                        Ok(s) => {
                            s.set_volume(sh.borrow().vol);
                            let mut g = sh.borrow_mut();
                            g.cur = i;
                            g.st = St::Playing;
                            g.len = (src.total() / src.rate() as u64) as u32;
                            g.at = 0;
                            g.pos = 0;
                            g.note = String::new();
                            drop(g);
                            stream = Some(s);
                            source = Some(src);
                        }
                        Err(e) => {
                            let mut g = sh.borrow_mut();
                            g.st = St::Stopped;
                            g.note = format!("No sound: {e:?}");
                        }
                    },
                    Some(Err(e)) => {
                        let mut g = sh.borrow_mut();
                        g.cur = i;
                        g.st = St::Stopped;
                        g.note = String::from(e);
                    }
                    None => {}
                }
            }
            win.invalidate();
        }
        let playing = sh.borrow().st == St::Playing;
        let mut idle = true;
        if playing {
            if let (Some(s), Some(src)) = (stream.as_mut(), source.as_mut()) {
                if at >= buf.len() && !ended {
                    // (about a tenth of a second at a time)
                    let n = src.read(&mut buf, (src.rate() / 10) as usize);
                    at = 0;
                    if n == 0 {
                        ended = true;
                    }
                }
                if at < buf.len() {
                    let k = s.try_write(&buf[at..]);
                    at += k;
                    idle = k == 0;
                }
                // (the clock: what was fed, less what is still queued)
                let ch = src.channels() as usize;
                let queued = s.queued() as u64 * src.rate() as u64 / 48_000 + ((buf.len() - at) / ch) as u64;
                let heard = src.pos().saturating_sub(queued);
                let secs = (heard / src.rate() as u64) as u32;
                let pos = (heard * 10_000 / src.total().max(1)).min(10_000) as u16;
                tick += 1;
                let changed = {
                    let mut g = sh.borrow_mut();
                    // (the bar moves as the track does, a dozen times a second at most; the clock by the second)
                    let c = g.at != secs || g.pos != pos && metallium_programs::ticks() >= shown_at + 8;
                    (g.at, g.pos) = (secs, pos);
                    c
                };
                if changed || tick % 20 == 0 {
                    shown_at = metallium_programs::ticks();
                    win.invalidate();
                }
                if ended && at >= buf.len() && s.queued() == 0 {
                    // (the end: the next track, or stop after the last)
                    let (cur, n) = {
                        let g = sh.borrow();
                        (g.cur, g.tracks.len())
                    };
                    stream = None;
                    source = None;
                    ended = false;
                    let mut g = sh.borrow_mut();
                    g.st = St::Stopped;
                    (g.at, g.pos) = (0, 0);
                    if cur + 1 < n {
                        g.cmd = Some(Cmd::Play(cur + 1));
                    }
                    drop(g);
                    win.invalidate();
                }
            }
        }
        async_rt::sleep(if playing && !idle { 1 } else if playing { 2 } else { 5 }).await;
    }
}

// ---- the window ----

#[derive(Clone, Copy, PartialEq, Eq)]
enum K {
    Track(usize),
    Play,
    Prev,
    Next,
    VolDown,
    VolUp,
    Bar,
}

struct MusicView {
    sh: Rc<RefCell<Shared>>,
    keys: Vec<(Rect, K)>,
    bar: Rect,
    pressed: Option<K>,
    /// Where the finger holds the progress bar, while it is on it.
    scrub: Option<u16>,
}

fn clock(s: u32) -> String {
    format!("{}:{:02}", s / 60, s % 60)
}

fn clip(s: &str, n: usize) -> String {
    if s.len() <= n { String::from(s) } else { format!("{}...", &s[..n.saturating_sub(3)]) }
}

impl MusicView {
    fn key_at(&self, x: i32, y: i32) -> Option<K> {
        self.keys.iter().find(|(r, _)| x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h).map(|&(_, k)| k)
    }
}

impl View for MusicView {
    fn refresh(&mut self) {
        let tracks = list_tracks();
        let mut sh = self.sh.borrow_mut();
        // (the track playing stays the one, wherever it is in the list now)
        let now = sh.tracks.get(sh.cur).map(|t| t.name.clone());
        sh.cur = now.and_then(|n| tracks.iter().position(|t| t.name == n)).unwrap_or(0);
        sh.tracks = tracks;
    }

    fn draw(&mut self, f: &mut Frame) {
        let sh = self.sh.borrow();
        let c = f.content();
        let gap = (c.w / 24).max(8);
        let w = c.w - 2 * gap;
        let mut y = c.y + gap;
        self.keys.clear();
        // what is playing, and the clock
        let title = sh.tracks.get(sh.cur).map_or(String::new(), |t| clip(&t.name, 26));
        f.text(c.x + gap, y, FaceId::Title, Ink::Primary, &title);
        y += 90;
        let state = match sh.st {
            St::Playing => "Playing",
            St::Paused => "Paused",
            St::Stopped => "Stopped",
        };
        f.text(c.x + gap, y, FaceId::Body, Ink::Dim, &if sh.note.is_empty() { format!("{state}   {} / {}", clock(self.scrub.map_or(sh.at, |k| (sh.len as u64 * k as u64 / 10_000) as u32)), clock(sh.len)) } else { sh.note.clone() });
        y += 70;
        // the progress bar (touch it to seek)
        let bar = Rect::new(c.x + gap, y, w, f.slider_height());
        f.slider_fine(bar, self.scrub.unwrap_or(sh.pos));
        self.bar = bar;
        self.keys.push((bar.inflate(20), K::Bar));
        y += bar.h + gap * 2;
        // previous, play or pause, next
        let bh = ((c.h - 14 * gap) / 9).clamp(90, 170);
        let third = (w - 2 * gap) / 3;
        for (i, (k, label)) in [(K::Prev, "Prev"), (K::Play, if sh.st == St::Playing { "Pause" } else { "Play" }), (K::Next, "Next")].iter().enumerate() {
            let r = Rect::new(c.x + gap + i as i32 * (third + gap), y, third, bh);
            self.keys.push((r, *k));
            f.button(r, if *k == K::Play { Tone::Accent } else { Tone::Control }, label, self.pressed == Some(*k));
        }
        y += bh + gap;
        let half = (w - gap) / 2;
        for (i, (k, label)) in [(K::VolDown, "Volume -"), (K::VolUp, "Volume +")].iter().enumerate() {
            let r = Rect::new(c.x + gap + i as i32 * (half + gap), y, half, bh * 3 / 4);
            self.keys.push((r, *k));
            f.button(r, Tone::Card, label, self.pressed == Some(*k));
        }
        y += bh * 3 / 4 + gap / 2;
        f.text(c.x + gap, y, FaceId::Caption, Ink::Dim, &format!("This app's volume {} %   (the volume keys set the system's)", sh.vol));
        y += 60;
        // the tracks: the page the playing one is on
        let row_h = (bh * 3 / 4).max(80);
        let per = (((c.y + c.h - y - gap) / (row_h + gap / 2)).max(1)) as usize;
        let first = sh.cur / per * per;
        for (j, t) in sh.tracks.iter().enumerate().skip(first).take(per) {
            let r = Rect::new(c.x + gap, y, w, row_h);
            self.keys.push((r, K::Track(j)));
            f.button(r, if j == sh.cur && sh.st != St::Stopped { Tone::Accent } else { Tone::Card }, &clip(&t.name, 30), self.pressed == Some(K::Track(j)));
            y += row_h + gap / 2;
        }
    }

    fn pointer(&mut self, _id: u8, phase: Phase, x: i32, y: i32) -> bool {
        match phase {
            Phase::Down => {
                self.pressed = self.key_at(x, y);
                self.scrub = (self.pressed == Some(K::Bar)).then(|| ui::slider_value_fine(self.bar, x));
                self.pressed.is_some()
            }
            Phase::Move if self.scrub.is_some() => {
                self.scrub = Some(ui::slider_value_fine(self.bar, x));
                true
            }
            Phase::Up => {
                let was = self.pressed.take();
                // (the bar held: the track goes to where the finger left it, on the bar or off it)
                if self.scrub.take().is_some() {
                    let k = ui::slider_value_fine(self.bar, x);
                    let mut sh = self.sh.borrow_mut();
                    // (the clock and the bar stay there until the player says otherwise; it says nothing while paused)
                    if sh.st != St::Stopped {
                        (sh.pos, sh.at) = (k, (sh.len as u64 * k as u64 / 10_000) as u32);
                    }
                    sh.cmd = Some(Cmd::Seek(k));
                    return true;
                }
                if let Some(k) = was.filter(|&k| self.key_at(x, y) == Some(k)) {
                    let mut sh = self.sh.borrow_mut();
                    sh.cmd = Some(match k {
                        K::Track(i) => Cmd::Play(i),
                        K::Play => Cmd::Toggle,
                        K::Prev => Cmd::Prev,
                        K::Next => Cmd::Next,
                        K::VolDown => Cmd::Vol(-10),
                        K::VolUp => Cmd::Vol(10),
                        K::Bar => Cmd::Seek(ui::slider_value_fine(self.bar, x)),
                    });
                }
                was.is_some()
            }
            Phase::Cancel => {
                self.scrub = None;
                self.pressed.take().is_some()
            }
            _ => false,
        }
    }
}

#[derive(Default)]
struct Music {
    sh: Option<Rc<RefCell<Shared>>>,
}

impl UIAbility for Music {
    fn on_create(&mut self, ctx: &AppContext) {
        println!("[music] started");
        let sh = Rc::new(RefCell::new(Shared { tracks: list_tracks(), cur: 0, st: St::Stopped, at: 0, len: 0, pos: 0, vol: 100, cmd: None, note: String::new() }));
        let win = app::open(ctx, "Music", MusicView { sh: sh.clone(), keys: Vec::new(), bar: Rect::new(0, 0, 1, 1), pressed: None, scrub: None });
        let s = sh.clone();
        ctx.spawn(async move { pump(win, s).await });
        self.sh = Some(sh);
    }
    fn on_foreground(&mut self, _ctx: &AppContext) {
        // (files may have been added meanwhile)
        if let Some(sh) = &self.sh {
            let mut g = sh.borrow_mut();
            if g.st == St::Stopped {
                g.tracks = list_tracks();
                g.cur = g.cur.min(g.tracks.len() - 1);
            }
        }
    }
}

metallium_app!(Music);
