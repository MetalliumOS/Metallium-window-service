#![no_std]
#![no_main]
// Recorder: records the microphone (`metallium_programs::audio::Recorder`, 48 kHz mono) for up to 30 seconds, shows the level while it does, plays the clip back through the audio
// service, and keeps the last clip as /data/recording.wav. The microphone needs the user's permission; SystemUI shows an indicator while it is on.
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
use metallium_programs::fs;
use metallium_programs::io::Write;
use metallium_programs::permissions::{self as perm, Answer, Permission};
use metallium_programs::*;
use metallium_window::os::app::{self, AppWindow, View};
use metallium_window::proto::Phase;
use metallium_window::ui::{Frame, Ink, Tone};

const RATE: usize = 48_000;
const MAX_SECS: usize = 30;
const WAV: &str = "/data/recording.wav";

#[derive(Clone, Copy, PartialEq, Eq)]
enum St {
    Idle,
    Recording,
    Playing,
}

#[derive(Clone, Copy)]
enum Cmd {
    Record,
    Play,
    Stop,
}

struct Shared {
    st: St,
    cmd: Option<Cmd>,
    /// Seconds recorded (or played), the clip's length, the level of the latest samples (0..100).
    secs: u32,
    clip_secs: u32,
    level: u32,
    note: String,
}

struct RecView {
    sh: Rc<RefCell<Shared>>,
    rec: Rect,
    play: Rect,
    pressed: Option<Cmd2>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cmd2 {
    Rec,
    Play,
}

impl View for RecView {
    fn draw(&mut self, f: &mut Frame) {
        let c = f.content();
        let gap = (c.w / 24).max(8);
        let bh = ((c.h - 6 * gap) / 6).clamp(60, 200);
        let w = c.w - 2 * gap;
        let g = self.sh.borrow();
        f.text(c.x + gap, c.y + gap, FaceId::Large, Ink::Primary, &format!("{}:{:02}", g.secs / 60, g.secs % 60));
        let bar = Rect::new(c.x + gap, c.y + gap * 3 + 48, w, (bh / 3).max(16));
        f.slider(bar, if g.st == St::Recording { g.level.min(100) as u8 } else { 0 });
        self.rec = Rect::new(c.x + gap, bar.y + bar.h + gap * 2, w, bh);
        self.play = Rect::new(c.x + gap, self.rec.y + bh + gap, w, bh);
        f.button(self.rec, Tone::Control, if g.st == St::Recording { "Stop" } else { "Record" }, self.pressed == Some(Cmd2::Rec));
        let label = if g.st == St::Playing { "Stop playing" } else { "Play" };
        f.button(self.play, Tone::Card, label, self.pressed == Some(Cmd2::Play));
        f.text(c.x + gap, self.play.y + bh + gap, FaceId::Body, Ink::Dim, &g.note);
    }

    fn pointer(&mut self, _id: u8, phase: Phase, x: i32, y: i32) -> bool {
        let hit = |r: Rect| x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h;
        let at = if hit(self.rec) {
            Some(Cmd2::Rec)
        } else if hit(self.play) {
            Some(Cmd2::Play)
        } else {
            None
        };
        match phase {
            Phase::Down => {
                self.pressed = at;
                at.is_some()
            }
            Phase::Up => {
                let was = self.pressed.take();
                if let Some(b) = was.filter(|&b| at == Some(b)) {
                    let mut g = self.sh.borrow_mut();
                    g.cmd = Some(match (b, g.st) {
                        (Cmd2::Rec, St::Recording) | (Cmd2::Play, St::Playing) => Cmd::Stop,
                        (Cmd2::Rec, _) => Cmd::Record,
                        (Cmd2::Play, _) => Cmd::Play,
                    });
                }
                was.is_some()
            }
            Phase::Cancel => self.pressed.take().is_some(),
            _ => false,
        }
    }
}

fn save_wav(clip: &[i16]) -> bool {
    let data = clip.len() as u32 * 2;
    let mut h = Vec::with_capacity(44);
    h.extend_from_slice(b"RIFF");
    h.extend_from_slice(&(36 + data).to_le_bytes());
    h.extend_from_slice(b"WAVEfmt ");
    h.extend_from_slice(&16u32.to_le_bytes());
    h.extend_from_slice(&1u16.to_le_bytes()); // PCM
    h.extend_from_slice(&1u16.to_le_bytes()); // mono
    h.extend_from_slice(&(RATE as u32).to_le_bytes());
    h.extend_from_slice(&(RATE as u32 * 2).to_le_bytes());
    h.extend_from_slice(&2u16.to_le_bytes());
    h.extend_from_slice(&16u16.to_le_bytes());
    h.extend_from_slice(b"data");
    h.extend_from_slice(&data.to_le_bytes());
    let Ok(mut file) = fs::File::create(WAV) else { return false };
    if file.write_all(&h).is_err() {
        return false;
    }
    for chunk in clip.chunks(4096) {
        let bytes: Vec<u8> = chunk.iter().flat_map(|s| s.to_le_bytes()).collect();
        if file.write_all(&bytes).is_err() {
            return false;
        }
    }
    true
}

fn say(sh: &Rc<RefCell<Shared>>, win: &AppWindow, s: &str) {
    sh.borrow_mut().note = String::from(s);
    win.invalidate();
}

async fn pump(win: AppWindow, sh: Rc<RefCell<Shared>>) {
    let mut clip: Vec<i16> = Vec::new();
    let mut rec: Option<Recorder> = None;
    let mut play: Option<(Stream, usize)> = None;
    let mut asked = false;
    loop {
        let cmd = sh.borrow_mut().cmd.take();
        match cmd {
            Some(Cmd::Record) if rec.is_none() => {
                play = None;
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
                            Ok(r) => {
                                rec = Some(r);
                                clip.clear();
                                let mut g = sh.borrow_mut();
                                g.st = St::Recording;
                                g.secs = 0;
                                g.note = String::from("Recording");
                            }
                            Err(RecordError::Busy) => say(&sh, &win, "Busy: something else is using the audio"),
                            Err(RecordError::NoMic) => say(&sh, &win, "No microphone available"),
                            Err(e) => say(&sh, &win, &format!("Could not record: {e:?}")),
                        }
                    }
                }
            }
            Some(Cmd::Play) if rec.is_none() && !clip.is_empty() => {
                println!("[recorder] playing {} samples", clip.len());
                if let Ok(s) = Stream::open(RATE as u32, 1) {
                    play = Some((s, 0));
                    let mut g = sh.borrow_mut();
                    g.st = St::Playing;
                    g.secs = 0;
                    g.note = String::from("Playing");
                } else {
                    say(&sh, &win, "Could not open the speaker");
                }
            }
            Some(Cmd::Play) if clip.is_empty() => say(&sh, &win, "Nothing recorded yet"),
            Some(Cmd::Stop) => {
                if let Some((s, _)) = play.take() {
                    s.flush();
                }
            }
            _ => {}
        }
        let mut finished = false;
        let mut ended = false;
        if let Some(r) = rec.as_mut() {
            let mut buf = [0i16; 2048];
            loop {
                let n = r.read(&mut buf);
                if n == 0 {
                    break;
                }
                let peak = buf[..n].iter().map(|v| (*v as i32).unsigned_abs()).max().unwrap_or(0);
                clip.extend_from_slice(&buf[..n]);
                let mut g = sh.borrow_mut();
                g.level = peak * 100 / 32768;
                g.secs = (clip.len() / RATE) as u32;
            }
            win.invalidate();
            if !r.running() {
                say(&sh, &win, "The microphone stopped");
                ended = true;
            }
            if clip.len() >= RATE * MAX_SECS || ended {
                finished = true;
            }
            // (a Stop command, below, ends it too)
        }
        if matches!(cmd, Some(Cmd::Stop)) && rec.is_some() {
            finished = true;
        }
        if finished {
            rec = None; // (dropped: the microphone goes off)
            let secs = (clip.len() / RATE) as u32;
            let peak = clip.iter().map(|v| (*v as i32).abs()).max().unwrap_or(0);
            println!("[recorder] clip: {} samples, peak {peak}", clip.len());
            let saved = save_wav(&clip);
            let mut g = sh.borrow_mut();
            g.st = St::Idle;
            g.clip_secs = secs;
            g.secs = secs;
            g.level = 0;
            g.note = format!("{} s recorded{}", secs, if saved { ", saved as recording.wav" } else { " (could not save)" });
            drop(g);
            win.invalidate();
        }
        if let Some((s, at)) = play.as_mut() {
            if *at < clip.len() {
                *at += s.try_write(&clip[*at..]);
            }
            let done = *at >= clip.len() && s.queued() == 0;
            let secs = ((*at as u32).saturating_sub(s.queued())) / RATE as u32;
            sh.borrow_mut().secs = secs;
            win.invalidate();
            if done {
                play = None;
            }
        }
        if play.is_none() && sh.borrow().st == St::Playing {
            let mut g = sh.borrow_mut();
            g.st = St::Idle;
            g.secs = g.clip_secs;
            g.note = String::from("Done");
            drop(g);
            win.invalidate();
        }
        async_rt::sleep(if rec.is_some() || play.is_some() { 5 } else { 10 }).await;
    }
}

#[derive(Default)]
struct RecorderApp;

impl UIAbility for RecorderApp {
    fn on_create(&mut self, ctx: &AppContext) {
        println!("[recorder] started");
        let sh = Rc::new(RefCell::new(Shared { st: St::Idle, cmd: None, secs: 0, clip_secs: 0, level: 0, note: String::from("Tap Record") }));
        let none = Rect::new(0, 0, 1, 1);
        let win = app::open(ctx, "Recorder", RecView { sh: sh.clone(), rec: none, play: none, pressed: None });
        ctx.spawn(async move { pump(win, sh).await });
    }
}

metallium_app!(RecorderApp);
