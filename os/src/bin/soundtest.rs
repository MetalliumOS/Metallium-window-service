#![no_std]
#![no_main]
// Sound test: plays short sounds through the audio service (`metallium_programs::audio`), in the formats a program may have: 48 kHz stereo as the speaker takes it, and 22.05 kHz mono
// (the stream converts), at the stream's own volume, with the system volume next to it.
extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use metallium_draw::{FaceId, Rect};
use metallium_programs::app::*;
use metallium_programs::audio::{self, Stream};
use metallium_programs::*;
use metallium_window::os::app::{self, AppWindow, View};
use metallium_window::proto::Phase;
use metallium_window::ui::{Frame, Ink, Tone};

/// A sine from the phase (0..65536 a cycle) as -32768..=32767: two parabolas, as the speaker's own test tone.
fn sine(phase: u32) -> i32 {
    let p = phase & 0xFFFF;
    let t = (p & 0x7FFF) as i64;
    let y = (t * (32768 - t) >> 13) as i32; // 0..=32768
    if p < 0x8000 { y.min(32767) } else { -y.min(32767) }
}

/// `ms` of a tone (or two) at `rate`, mono: a quick fade in and out so it does not click.
fn tone(rate: u32, freqs: &[u32], ms: u32) -> Vec<i16> {
    let n = (rate as u64 * ms as u64 / 1000) as usize;
    let fade = (rate as usize / 100).max(1);
    (0..n)
        .map(|i| {
            let mut sum = 0i32;
            for &f in freqs {
                sum += sine((i as u64 * f as u64 * 65536 / rate as u64) as u32) / freqs.len() as i32;
            }
            let g = if i < fade { i * 1000 / fade } else if n - i < fade { (n - i) * 1000 / fade } else { 1000 } as i32;
            (sum * 6 / 10 * g / 1000) as i16
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum B {
    A440,
    Chord,
    Glide,
    Down,
    Up,
}

struct SoundView {
    keys: Vec<(Rect, B)>,
    pressed: Option<B>,
    master: u32,
    note: String,
}

impl SoundView {
    fn key_at(&self, x: i32, y: i32) -> Option<B> {
        self.keys.iter().find(|(r, _)| x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h).map(|&(_, b)| b)
    }

    fn press(&mut self, b: B) {
        match b {
            B::Down | B::Up => {
                let m = if b == B::Up { (self.master + 10).min(100) } else { self.master.saturating_sub(10) };
                if audio::set_master_volume(m) {
                    self.master = m;
                    self.note = String::new();
                } else {
                    // (the system volume is the user's: only SystemUI and Settings hold the control endpoint; the volume keys and Settings' slider change it)
                    self.note = String::from("Refused: apps cannot change the system volume");
                }
            }
            _ => {
                let played = match Stream::open(if b == B::Chord { 22_050 } else { 48_000 }, 1) {
                    Ok(mut s) => {
                        match b {
                            B::A440 => s.write(&tone(48_000, &[440], 700)),
                            B::Chord => s.write(&tone(22_050, &[262, 330, 392], 900)),
                            _ => {
                                for f in (300..1200).step_by(60) {
                                    s.write(&tone(48_000, &[f], 70));
                                }
                            }
                        }
                        // (the stream ends when it is dropped, after what is queued has been played)
                        s.drain();
                        String::from("played")
                    }
                    Err(e) => format!("no sound: {e:?}"),
                };
                self.note = played;
            }
        }
    }
}

impl View for SoundView {
    fn draw(&mut self, f: &mut Frame) {
        let c = f.content();
        let gap = (c.w / 24).max(8);
        let bh = ((c.h - 6 * gap) / 6).clamp(60, 200);
        let w = c.w - 2 * gap;
        self.keys.clear();
        let rows = [(B::A440, "A 440 Hz (48 kHz)"), (B::Chord, "C chord (22.05 kHz mono)"), (B::Glide, "Glide")];
        for (i, (b, label)) in rows.iter().enumerate() {
            let r = Rect::new(c.x + gap, c.y + gap + i as i32 * (bh + gap), w, bh);
            self.keys.push((r, *b));
            f.button(r, Tone::Control, label, self.pressed == Some(*b));
        }
        let y = c.y + gap + 3 * (bh + gap);
        let half = (w - gap) / 2;
        for (i, (b, label)) in [(B::Down, "Volume -"), (B::Up, "Volume +")].iter().enumerate() {
            let r = Rect::new(c.x + gap + i as i32 * (half + gap), y, half, bh);
            self.keys.push((r, *b));
            f.button(r, Tone::Card, label, self.pressed == Some(*b));
        }
        f.text(c.x + gap, y + bh + gap, FaceId::Large, Ink::Primary, &format!("System volume {}%", self.master));
        f.text(c.x + gap, y + bh + gap * 3, FaceId::Large, Ink::Dim, &self.note);
    }

    fn pointer(&mut self, _id: u8, phase: Phase, x: i32, y: i32) -> bool {
        match phase {
            Phase::Down => {
                self.pressed = self.key_at(x, y);
                self.pressed.is_some()
            }
            Phase::Up => {
                let was = self.pressed.take();
                if let Some(b) = was.filter(|&b| self.key_at(x, y) == Some(b)) {
                    self.note = String::from("playing...");
                    self.press(b);
                }
                was.is_some()
            }
            Phase::Cancel => self.pressed.take().is_some(),
            _ => false,
        }
    }
}

#[derive(Default)]
struct SoundTest {
    win: Option<AppWindow>,
}

impl UIAbility for SoundTest {
    fn on_create(&mut self, ctx: &AppContext) {
        println!("[soundtest] started");
        let master = audio::master_volume().unwrap_or(0);
        self.win = Some(app::open(ctx, "Sound test", SoundView { keys: Vec::new(), pressed: None, master, note: String::new() }));
    }
}

metallium_app!(SoundTest);
