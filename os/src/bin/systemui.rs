//! systemui: the system's own windows on the window service, in the manner of Windows Phone 8.1's: the status bar at the top, the action center pulled down from it
//! (the date and the battery, four quick actions, the brightness, the notifications the program manager keeps), the navigation bar at the bottom (back, start,
//! recents), recents (the running apps as a row of cards), the on-screen keyboard, the volume banner and the permission questions. Flat: black, white text, the
//! Magic for what is on or pressed; no glass.
//! It is the desktop (`role = desktop`, a shell client): its windows are overlays, above the apps and start. The app's window is placed between the status bar and
//! the navigation bar (`SET_INSETS`).
//! Drawn for the GPU compositor: the action center's picture is made once and kept (only how much of it shows changes while it is pulled); recents' cards are the
//! apps' own pictures, scaled by the compositor.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::{format, string::String, vec::Vec};
use metallium_draw::{CommandList, FaceId, ImageId, Rect};
use metallium_programs::app::*;
use metallium_programs::async_rt::{self, timeout};
use metallium_programs::apps::RunningApp;
use metallium_programs::notifications::{Entry, Shade};
use metallium_programs::*;
use metallium_window::bars;
use metallium_window::proto::Battery;
use metallium_window::os::Windows;
use metallium_window::proto::{Event, InputKind, Kind, Lang, Phase};
use metallium_window::keyboard::{self as kbd, Key, Layer, Pad};
use metallium_window::suggest::{self, Suggest};
use metallium_window::ui::{self, Icon, Ink, Theme};
use metallium_window::Window;

#[derive(Default)]
struct SystemUi;

/// The page's colour and the text on it (8.1's dark theme).
#[path = "../wifilink.rs"]
mod wifilink;
#[path = "../wallpaper.rs"]
mod wallpaper;
#[path = "../clock.rs"]
mod clock;
use clock::{date_text, now};

const BG: u32 = 0x000000;
const INK: u32 = 0xFFFFFF;
const DIM: u32 = 150;

/// A line in whole pixels.
fn stroke(l: &mut CommandList, a: (i32, i32), b: (i32, i32), w: i32, color: u32) {
    let _ = l.line((a.0 * 16, a.1 * 16), (b.0 * 16, b.1 * 16), w * 16, color, 255);
}

/// A square outline `w` wide just inside `r`.
fn frame(l: &mut CommandList, r: Rect, w: i32, color: u32) {
    let _ = l.fill(Rect::new(r.x, r.y, r.w, w), color);
    let _ = l.fill(Rect::new(r.x, r.y + r.h - w, r.w, w), color);
    let _ = l.fill(Rect::new(r.x, r.y + w, w, r.h - 2 * w), color);
    let _ = l.fill(Rect::new(r.x + r.w - w, r.y + w, w, r.h - 2 * w), color);
}

/// The cosine and sine of `deg` (a multiple of 15), times 4096.
fn trig(deg: i32) -> (i32, i32) {
    const C: [i32; 7] = [4096, 3956, 3547, 2896, 2048, 1060, 0];
    let cos = |d: i32| {
        let d = d.rem_euclid(360);
        let d = if d > 180 { 360 - d } else { d };
        if d <= 90 { C[(d / 15) as usize] } else { -C[((180 - d) / 15) as usize] }
    };
    (cos(deg), cos(deg - 90))
}

/// An icon's line: `w` wide through `pts`, with round ends and round joints (all in 16ths of a pixel).
fn path(l: &mut CommandList, pts: &[(i32, i32)], w: i32, color: u32) {
    for p in pts.windows(2) {
        let _ = l.line(p[0], p[1], w, color, 255);
    }
    for &p in pts {
        let _ = l.disc(p, w / 2, color, 255);
    }
}

/// The points of an arc about `c` with radius `r`, from `from` to `to` degrees (multiples of 15, counted anticlockwise from the right), in 16ths of a pixel.
fn arc_pts(c: (i32, i32), r: i32, from: i32, to: i32) -> Vec<(i32, i32)> {
    (from..=to)
        .step_by(15)
        .map(|d| {
            let (co, si) = trig(d);
            (c.0 + r * co / 4096, c.1 - r * si / 4096)
        })
        .collect()
}

fn text(l: &mut CommandList, x: i32, y: i32, face: FaceId, color: u32, alpha: u32, s: &str) {
    let b = ui::bounds(face, s);
    let _ = l.label(x - b.x, y - b.y, face, color, alpha, s);
}

/// `band` filled with `color` except for `holes` (rectangles that do not overlap): the page is dark and the holes stay empty, for glass panes to show through.
fn fill_except(l: &mut CommandList, band: Rect, holes: &[Rect], color: u32) {
    let hs: Vec<Rect> = holes.iter().map(|h| h.intersect(&band)).filter(|h| !h.is_empty()).collect();
    let mut ys: Vec<i32> = alloc::vec![band.y, band.bottom()];
    for h in &hs {
        ys.push(h.y);
        ys.push(h.bottom());
    }
    ys.sort_unstable();
    ys.dedup();
    for p in ys.windows(2) {
        let (y0, y1) = (p[0], p[1]);
        let mut xs: Vec<(i32, i32)> = hs.iter().filter(|h| h.y < y1 && h.bottom() > y0).map(|h| (h.x, h.right())).collect();
        xs.sort_unstable();
        let mut x = band.x;
        for (a, b) in xs {
            if a > x {
                let _ = l.fill(Rect::new(x, y0, a - x, y1 - y0), color);
            }
            x = x.max(b);
        }
        if x < band.right() {
            let _ = l.fill(Rect::new(x, y0, band.right() - x, y1 - y0), color);
        }
    }
}

fn centred(l: &mut CommandList, r: Rect, face: FaceId, color: u32, alpha: u32, s: &str) {
    let b = ui::bounds(face, s);
    let _ = l.label(r.x + (r.w - b.w) / 2 - b.x, r.y + (r.h - b.h) / 2 - b.y, face, color, alpha, s);
}

/// The navigation bar, `w` x `h`, black: back (an arrow; with the keyboard up, a chevron down that puts it away), start (a square of four tiles' worth: an outline
/// round a smaller square) and recents (two cards, one behind the other). The button under a finger is drawn grey.
fn nav_bar(w: i32, h: i32, t: &Theme, pressed: Option<usize>, kb: bool) -> CommandList {
    let mut l = CommandList::new();
    let _ = l.fill(Rect::new(0, 0, w, h), BG);
    // (the icons are drawn in 16ths of a pixel: `s` is half an icon's size, `lw` its line's width)
    let s = (h * 22 / 100).max(10) * 16;
    let lw = (h / 26).max(3) * 16;
    for k in 0..3usize {
        let (cx, cy) = (w * (2 * k as i32 + 1) / 6 * 16, h / 2 * 16);
        let c = if pressed == Some(k) { Theme::PLAIN } else { INK };
        let at = |x: i32, y: i32| (cx + s * x / 100, cy + s * y / 100);
        match k {
            // hide the keyboard: an arrowhead pointing down
            0 if kb => bars::keyboard_down(&mut l, w, 0, h, c),
            // back: an arrow to the left
            0 => {
                path(&mut l, &[at(-100, 0), at(100, 0)], lw, c);
                path(&mut l, &[at(-25, -75), at(-100, 0), at(-25, 75)], lw, c);
            }
            // home: a ring
            1 => path(&mut l, &arc_pts((cx, cy), s, 0, 360), lw, c),
            // recents: a window in front of another
            _ => {
                path(&mut l, &[at(-100, -55), at(55, -55), at(55, 100), at(-100, 100), at(-100, -55)], lw, c);
                path(&mut l, &[at(-55, -55), at(-55, -100), at(100, -100), at(100, 55), at(55, 55)], lw, c);
            }
        }
    }
    l
}

/// Whether a program is recording with the microphone (a helper thread asks the audio service: while the microphone starts, that service may take seconds to answer).
static MIC_ON: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn mic_on() -> bool {
    MIC_ON.load(core::sync::atomic::Ordering::Relaxed)
}

/// The status bar, black: the network at the left (the Wi-Fi's arcs while `wifi`, that is, connected), the battery and the clock at the right.
fn status_bar(w: i32, h: i32, t: &Theme, wifi: bool, rec: Option<u32>, power: Option<Battery>) -> CommandList {
    let ((hh, mm), _) = now();
    let mut f = ui::Frame::new((w as u32, h as u32), (0, 0), *t);
    bars::status(&mut f, w, h, wifi, Some((hh, mm)), power);
    let mut l = f.into_list();
    let m = w / 24;
    let clock = format!("{hh:02}:{mm:02}");
    let b = ui::bounds(FaceId::Body, &clock);
    let y = (h - b.h) / 2;
    let (gh, bh) = (b.h, b.h * 4 / 5);
    // a screen recording: a red dot and the time it has run
    if let Some(secs) = rec {
        let x = m + if wifi { gh * 13 / 10 + m } else { 0 };
        let d = (gh * 3 / 5).max(8);
        let _ = l.disc(((x * 2 + d) * 8, h * 8), d * 8, 0xE53935, 255);
        text(&mut l, x + d + 10, y, FaceId::Body, INK, 255, &format!("{}:{:02}", secs / 60, secs % 60));
    }
    // the microphone is on: an orange dot at the clock's left (the privacy indicator: it shows whatever app is recording)
    if mic_on() {
        let d = (gh * 3 / 5).max(8);
        let x = w - m - b.w - m / 2 - bh * 2 - 6 - m - 2 * d;
        let _ = l.disc(((x + d) * 8, h * 8), d * 8, 0xFF9800, 255);
    }
    l
}

/// Recents' cards' corners (screen pixels), and how far a finger moves before a touch is a swipe.
const CARD_RADIUS: i32 = 0;
const SLOP: i32 = 24;

/// One card in recents: an open app (`app` is always there now: home has no card); where it is now, and what the window service was last told (the card, its text's fade).
struct Card {
    app: Option<RunningApp>,
    cur: Rect,
    sent: Option<(Rect, u8)>,
}

impl Card {
    /// What the window service knows the card by.
    fn task(&self) -> u32 {
        self.app.as_ref().map_or(metallium_window::proto::op::HOME_CARD, |a| a.task as u32)
    }
}

/// What recents does once its cards have settled.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum After {
    Nothing,
    /// The card grew back to the whole screen: its app is in front again, recents goes.
    Opened,
    /// The card went off the bottom: its app is closed.
    Closed(usize),
}

/// A finger in recents: where it went down, the scroll then, and what it turned out to be (`None` not decided yet; `Some(None)` sideways, `Some(Some(i))` card `i` pushed up).
struct RTouch {
    x0: i32,
    y0: i32,
    scroll0: i32,
    what: Option<Option<usize>>,
}

/// Recents: the running apps as cards (the one in front last first, left to right), as the home screen's overview shows its pages.
struct Recents {
    cards: Vec<Card>,
    /// How far the row is scrolled (pixels; 0 has the first card in the middle), and where it is going.
    scroll: i32,
    scroll_to: i32,
    /// The overlay that takes recents' touches (nothing drawn; made once the finger lets go, until then the cards follow the finger).
    win: Option<Window>,
    /// The cards follow the handle's finger: its progress (thousandths of the way to recents).
    follow: Option<i32>,
    /// The card of the app that was in front when recents came (0, the most recent).
    front: usize,
    /// Recents came from the home screen (no card is the screen's): leaving it without choosing a card is home.
    from_home: bool,
    /// A card that grows to the whole screen (opening its app), and one pushed up (by this much; past the top: closing).
    open: Option<usize>,
    lift: Option<(usize, i32)>,
    after: After,
    touch: Option<RTouch>,
    /// The names drawn on the overlay: each card's number and where it was.
    names: Vec<(usize, i32)>,
}



const TILES: [&str; 5] = ["wi-fi", "bluetooth", "airplane", "lock", "record"];
/// The quick actions as the shade shows them: the name under the symbol, and the symbol (the toolkit's, as Settings' rows have them).
const TILE_LOOKS: [(&str, Icon); 5] = [("Wi-Fi", Icon::Wifi(0)), ("Bluetooth", Icon::Bluetooth), ("Airplane", Icon::Airplane), ("Lock", Icon::Lock), ("Record", Icon::Record)];
/// A notification's card and the room under it.
const NOTE_H: i32 = 180;
const NOTE_STEP: i32 = NOTE_H + 12;
/// The screen recorder's tile: it starts and stops a recording (shown on while one runs).
const REC_TILE: usize = 4;
/// Where recordings are kept (the shared media folder, where the Gallery looks): `REC_nnnn_ppp.mrec`, part after part (the file system takes no file over 16 MiB, so a part
/// ends at about `REC_PART` bytes and the next one goes on from it). A part's first bytes: `MREC2`, 3 zero bytes, the width and height (32 bits each); then per frame the
/// milliseconds since the first (32 bits), the length of what follows (32 bits), and the frame as what changed since the one before (the first: since black): pairs of
/// 16 bits, `skip` pixels unchanged and `n` pixels that follow, RGB 5-6-5 each, until all `width * height` are covered. A frame is only there where the screen changed.
const REC_DIR: &str = "/data/media/Videos";
const REC_PART: u64 = 12 << 20;
/// The action center's ledge at the bottom: its height (42 px on a 1080 px wide screen).
fn ledge_h(w: i32) -> i32 {
    (w * 42 / 1080).max(24)
}

/// The quick actions' size, the screen's side margin and the gap between them, for a shade `w` wide: the same margin and gap as the Start screen's tiles (start.rs `grid`).
fn tile_geom(w: i32) -> (i32, i32, i32) {
    let n = TILES.len() as i32;
    let (margin, gap) = (w / 24, (w / 90).max(6));
    ((w - 2 * margin - (n - 1) * gap) / n, margin, gap)
}

/// A screen recording being made: the window service copies the screen into shared memory (`Windows::capture_on`), and each new frame is written to the file.
struct Recorder {
    mem: usize,
    size: (u32, u32),
    file: fs::File,
    /// The file names' number (`REC_nnnn`), the part being written and how much of it is.
    number: u32,
    part: u32,
    bytes: u64,
    seen: u32,
    first: Option<u32>,
    started: u64,
    frames: u32,
    /// The last frame written (RGB 5-6-5), the one being made, and the bytes of the frame record.
    prev: Vec<u16>,
    cur: Vec<u16>,
    out: Vec<u8>,
    /// Where the time goes (microseconds, summed): making the frame, writing it; and the bytes written in all.
    t_make: u64,
    t_write: u64,
    total: u64,
}

/// A part's file: its header written.
fn rec_part_file(number: u32, part: u32, size: (u32, u32)) -> Option<fs::File> {
    use metallium_programs::io::Write;
    let mut file = fs::File::create(&format!("{REC_DIR}/REC_{number:04}_{part:03}.mrec")).ok()?;
    let mut head = [0u8; 16];
    head[..5].copy_from_slice(b"MREC2");
    head[8..12].copy_from_slice(&size.0.to_le_bytes());
    head[12..16].copy_from_slice(&size.1.to_le_bytes());
    file.write_all(&head).ok()?;
    Some(file)
}
/// The tiles that act once when touched instead of toggling: Lock and Add user.
const LOCK_TILE: usize = 3;
/// The radios' tiles act when the finger lifts: held instead (and not moved), they open their page in Settings.
const WIFI_TILE: usize = 0;
const AIRPLANE_TILE: usize = 2;
const HOLD_TICKS: u64 = 50;
/// How long a radio's tile shows what was asked for before it follows what the driver says.
const RADIO_SETTLE: u64 = 300;
/// An app opened from the action center: its pieces leave as home's tiles do (`WAVE_TICKS`), then the app is asked for; the center stays, black, until the app
/// has drawn, and `LEAVE_MOST` at most.
const WAVE_TICKS: u64 = 50;
const LEAVE_SETTLE: u64 = 5;
const LEAVE_MOST: u64 = 150;

/// What is opened from the action center.
enum Open {
    /// Settings, on a radio's page.
    Page(&'static str),
    Notification(String, u32),
}

struct Leaving {
    /// What to open once the pieces are gone, and when; then `None`.
    open: Option<(Open, u64)>,
    /// What the app in front showed as it was asked for, and when to stop waiting for it to draw.
    was: u64,
    until: u64,
}

/// The quick actions that are radios. Airplane mode switches Wi-Fi off and back: it is the only radio that is ever on (the cellular radio is left off, and
/// there is no Bluetooth driver).
#[derive(Default)]
struct Radios {
    airplane: bool,
    /// Whether Wi-Fi was on when airplane mode began: it is switched on again when it ends.
    wifi_before: bool,
    /// Until when the Wi-Fi tile shows what was asked for.
    until: u64,
}

impl Radios {
    /// The tile `i` was tapped: what to tell the Wi-Fi driver (`Some(on)`), if anything. `on`: whether Wi-Fi is on.
    fn tap(&mut self, i: usize, on: bool) -> Option<bool> {
        match i {
            WIFI_TILE => {
                self.airplane &= on;
                Some(!on)
            }
            AIRPLANE_TILE => {
                self.airplane = !self.airplane;
                if self.airplane {
                    self.wifi_before = on;
                    on.then_some(false)
                } else {
                    self.wifi_before.then_some(true)
                }
            }
            // (Bluetooth: nothing to switch)
            _ => None,
        }
    }
}
/// Tiles a row.
const ROW: usize = TILES.len();
/// The rows of tiles, and how far down one row is from the last (the side, its label and a gap).

/// Where the screen's brightness is kept between boots: the percentage as text (when the data volume is there).
const BRIGHTNESS_PATH: &str = "/data/programdata/systemui/systemui-brightness";
/// Where the screen timeout is kept between boots: seconds as text.
const TIMEOUT_PATH: &str = "/data/programdata/systemui/systemui-screen-timeout";
/// Where the system's look is kept between boots (Settings changes it): `Theme::pack`'s four words in hex, one line.
const THEME_PATH: &str = "/data/programdata/systemui/systemui-theme";

/// Joining a saved Wi-Fi network again: after a boot, and when the link is lost.
#[derive(Default)]
struct Rejoin {
    link: Option<wifilink::WifiLink>,
    none: bool,
    /// Attempts since the last connection and when the next may be made; when the next scan may be made, and how long after that the one after it.
    tries: u32,
    at: u64,
    scan_at: u64,
    wait: u64,
}

impl Rejoin {
    /// Whether Wi-Fi is connected to a network, as last read.
    fn wifi_on(&mut self) -> Option<bool> {
        use metallium_wifi::page::State;
        let l = self.link.as_mut()?;
        l.read();
        l.heard.then(|| !matches!(l.now.state, State::Off | State::Broken))
    }

    /// Switch Wi-Fi on or off. On: a saved network is looked for at once.
    fn switch(&mut self, on: bool) {
        use metallium_wifi::page as wp;
        let Some(l) = self.link.as_mut() else { return };
        l.send(wp::Command::new(0, if on { wp::Op::On } else { wp::Op::Off }));
        (self.tries, self.at, self.scan_at, self.wait) = (0, 0, 0, 0);
        println!("[systemui] Wi-Fi switched {} from the action center", if on { "on" } else { "off" });
    }

    fn connected(&self) -> bool {
        self.link.as_ref().is_some_and(|l| l.heard && l.now.state == metallium_wifi::page::State::Connected)
    }

    fn step(&mut self, sys: &Windows, now: u64) {
        use metallium_wifi::page::{self as wp, State};
        if self.link.is_none() {
            if self.none {
                return;
            }
            match wifilink::WifiLink::open(*sys) {
                Ok(l) => self.link = Some(l),
                Err(absent) => {
                    self.none = absent;
                    return;
                }
            }
        }
        let Some(l) = self.link.as_mut() else { return };
        l.read();
        // (before the driver is up, nothing takes a command)
        if !l.heard {
            return;
        }
        match l.now.state {
            State::Connected => (self.tries, self.wait, self.scan_at) = (0, 0, 0),
            State::Idle if now >= self.at => {
                let saved = wifilink::saved(wifilink::SHELL_FILE);
                if saved.is_empty() {
                    return;
                }
                let found = saved.iter().find_map(|s| l.now.nets().iter().find(|n| n.ssid() == s.ssid).map(|n| (s, *n)));
                match found {
                    // (three tries: a passphrase that has changed is not tried for ever)
                    Some((s, n)) if self.tries < 3 => {
                        if let Some(c) = wp::Command::connect(0, n.ssid(), [0; 6], &s.pass) {
                            println!("[systemui] Wi-Fi: joining a saved network");
                            l.send(c);
                            self.tries += 1;
                            self.at = now + 3000;
                        }
                    }
                    Some(_) => {}
                    // (not heard: look again, later and later, up to every five minutes; a scan only listens)
                    None if now >= self.scan_at => {
                        l.send(wp::Command::new(0, wp::Op::Scan));
                        self.wait = (self.wait * 2).clamp(3000, 30000);
                        self.scan_at = now + self.wait;
                    }
                    None => {}
                }
            }
            _ => {}
        }
    }
}

/// The look kept from before, if there is one that reads.
fn kept_theme() -> Option<Theme> {
    let t = fs::read_to_string(THEME_PATH).ok()?;
    let w: Vec<u64> = t.split_whitespace().filter_map(|x| u64::from_str_radix(x, 16).ok()).collect();
    (w.len() == 4).then(|| Theme::unpack([w[0], w[1], w[2], w[3]]))
}

/// SystemUI's own data folder (nothing else makes it).
fn make_data_dir() {
    let _ = fs::create_dir("/data/programdata");
    let _ = fs::create_dir("/data/programdata/systemui");
}

/// Write `t` where [`kept_theme`] reads it.
fn keep_theme(t: &Theme) {
    make_data_dir();
    let w = t.pack();
    match fs::write(THEME_PATH, format!("{:x} {:x} {:x} {:x}\n", w[0], w[1], w[2], w[3]).as_bytes()) {
        Ok(_) => println!("[systemui] a new look, saved"),
        Err(e) => println!("[systemui] a new look (not saved: {e:?})"),
    }
}

struct Ui {
    win: Windows,
    bar: Window,
    shade: Option<Window>,
    size: (i32, i32),
    bar_h: i32,
    /// The shade's window was just made: the bar is to be emptied before it is shown.
    shade_made: bool,
    /// The action center's ledge window (made with the first pull) and where it is on the screen.
    ledge: Option<Window>,
    /// The shade's window has its picture (drawn once, kept by the compositor).
    shade_pic: bool,
    ledge_y: i32,
    /// The shade's window while it is shut: no size, its picture and wallpaper kept.
    parked: Option<Window>,
    /// How fast the finger that pulls the shade was going when it last moved (pixels a report, down positive, decaying) and when: where the shade settles on release.
    pull_v: i32,
    pull_at: u64,
    /// How far down the shade reaches (screen pixels, from the top; at most `full()`), where it is going, and the finger that pulls it: (screen y of the touch, the shade's height then).
    shade_h: i32,
    target: i32,
    pull: Option<(i32, i32)>,
    /// Where a finger went down on the action center (its own coordinates), until it lifts.
    tap_at: Option<(i32, i32)>,
    /// A finger went down on the open shade at a side edge (where it is): a swipe inward is back, which closes the shade (the shade lies over the gesture bar's side strips).
    back_from: Option<i32>,
    tiles: [bool; TILES.len()],
    /// A radio's tile under a finger that has not moved: which, where it went down and when. And one tapped, for the main loop to act on.
    held: Option<(usize, i32, i32, u64)>,
    tapped: Option<usize>,
    /// An app is being opened from the action center.
    leaving: Option<Leaving>,
    /// Wi-Fi is connected to a network: the status bar shows its symbol.
    online: bool,
    /// The screen recording, when it starts (ticks; a moment after the tap, so that the shade has gone from the screen), and the second the bar last showed.
    rec: Option<Recorder>,
    rec_at: u64,
    rec_shown: u32,
    /// Whether the bar was last drawn with the microphone indicator on.
    mic_shown: bool,
    notes: Vec<Entry>,
    board: Option<Shade>,
    seen: u32,
    /// What the action center's picture was drawn from has changed since it was drawn.
    dirty: bool,
    /// The battery as last asked.
    battery: Option<Battery>,
    /// Which low battery warnings were given, and the one on the screen.
    low: bars::LowBattery,
    low_warn: Option<LowWarn>,
    /// The screen's brightness (percent), and whether a finger is on the slider (it does not pull the shade then).
    bright: u8,
    sliding: bool,
    /// Whether the panel has been told `bright` (moves are gathered and sent once per turn of the loop).
    bright_sent: bool,
    /// The gesture bar's windows: the handle at the bottom, the left and the right back strips; and the swipe going on: (which, where it went down, in that window's coordinates).
    gest: [Window; 3],
    gest_h: i32,
    swipe: Option<(usize, i32, i32)>,
    /// The navigation bar's button under a finger (0 back, 1 home, 2 recents), lit while it is down.
    nav_down: Option<usize>,
    /// An app is in front (the window service says so with the side strips' CONFIGURE: they are shown only then).
    in_app: bool,
    /// The app in front asked for the whole screen (`STATE_FULLSCREEN` in the strips' CONFIGURE): the bars hide, but for a while after a swipe in from an edge (until
    /// `reveal_until`, a tick); `hidden` is what they are now, `edge` a swipe on a hidden bar's strip (which strip: 0 the top, 1 the bottom; where it went down).
    fullscreen: bool,
    reveal_until: u64,
    hidden: bool,
    edge: Option<(usize, i32)>,
    recents: Option<Recents>,
    /// The system's look (the window service's: read at the start and again when it changes).
    theme: Theme,
    kb: Keyboard,
    /// The program manager's question to the user (an app asked for a permission), on the screen.
    ask: Option<Ask>,
    /// The volume panel (shown while the volume keys are used, or a finger is on it), and a volume key held down: (direction, the tick of its next repeat).
    vol: Option<Vol>,
    vol_hold: Option<(i32, u64)>,
}

/// The volume banner across the top of the screen, with a level bar; it goes `until` (a tick) unless a finger is on it.
struct Vol {
    pop: Pop,
    win: Window,
    level: u8,
    until: u64,
    /// The slider, where it is once the card is in place.
    track: Rect,
    touching: bool,
}

const VOL_STEP: i32 = 5;
/// How long the panel stays after the last key (ticks of 10 ms), the wait before a held key repeats, and the time between repeats.
const VOL_SHOW: u64 = 200;
const VOL_HOLD: u64 = 40;
const VOL_EVERY: u64 = 10;

/// The cards at the top of the screen (the volume, the low battery warning, the permission question) come and go alike, as the keyboard does: the card drops a third of
/// its height into place as it appears, and the other way about. A card is drawn once; the compositor moves and fades it, so no frame of that draws anything.
/// Behind it lies a window with nothing in it, which takes the touches beside the card. How long coming and going take (ticks).
const POP_TICKS: u64 = 20;

/// A card's two windows, and where it is in coming or going.
#[derive(Clone, Copy)]
struct Pop {
    /// The card's own window, its height, and the empty window behind it (see `POP_TICKS`).
    win: Window,
    ch: i32,
    beside: Window,
    /// The card covers the status bar: it begins at the top of the screen and is this much taller than what it shows (`ch` counts it), so that nothing of that
    /// lies where the bar was (and under a notch).
    pad: i32,
    /// When it began to come.
    t0: u64,
    /// When it began to go.
    gone: Option<u64>,
    /// It is where it stays: nothing moves.
    settled: bool,
}

impl Pop {
    fn close(&mut self) {
        if self.gone.is_none() {
            self.gone = Some(ticks());
            self.settled = false;
        }
    }

    /// A card that was going comes again, from about where it is.
    fn reopen(&mut self) {
        if let Some(at) = self.gone.take() {
            let now = ticks();
            self.t0 = now.saturating_sub(POP_TICKS.saturating_sub(now - at));
            self.settled = false;
        }
    }

    fn over(&self) -> bool {
        ticks() - self.gone.unwrap_or(self.t0) >= POP_TICKS
    }

    /// How far above its place the card is now (zero or less), and its fade (0 shows, 255 is gone).
    fn at(&self) -> (i32, u8) {
        let k = ((ticks() - self.gone.unwrap_or(self.t0)).min(POP_TICKS) * 1000 / POP_TICKS) as i32;
        let e = if self.gone.is_some() { 1000 - metallium_window::ui::ease_out(k) } else { metallium_window::ui::ease_out(k) };
        // (the fade: smooth at both ends)
        let a = e * e * (3000 - 2 * e) / 1_000_000;
        (-(self.ch * KB_RISE_PCT / 100) * (1000 - e) / 1000, (255 - 255 * a / 1000) as u8)
    }
}

/// The height of the buttons of the cards under the status bar (the low battery warning, the permission question), on a screen `h` high.
fn card_button_height(h: i32) -> i32 {
    ((h / 6).max(360) / 4).max(110)
}

/// The low battery warning: a card under the status bar, until "OK" or the charger.
struct LowWarn {
    pop: Pop,
    win: Window,
    percent: u8,
    /// The card's size, its "OK" button, and whether a finger is on it.
    size: (i32, i32),
    ok: Rect,
    down: bool,
}

/// A permission question: "Allow <app> to use the camera?", over everything but the bars, until it is answered (the navigation bar's buttons answer no).
struct Ask {
    pop: Pop,
    id: String,
    k: usize,
    win: Window,
    /// The buttons in the window's coordinates: "Don't allow", "Allow"; the one under a finger.
    buttons: [Rect; 2],
    card: Rect,
    down: Option<usize>,
    lines: [String; 2],
}

/// The keyboard's layout for the system's language ([`kbd::LAYOUTS`]).
fn layout_of(lang: u8) -> u8 {
    match Lang::from_u8(lang) {
        Lang::De => 1,
        Lang::Fr => 2,
        Lang::Es => 3,
        Lang::En | Lang::Nl => 0,
    }
}

/// The on-screen keyboard: a window at the bottom (above the handle's strip, which stays under it for the home swipe), slid up while an app types (`Event::Input`).
struct Keyboard {
    win: Window,
    /// Whether an app types now, how far up the keyboard is (pixels shown, 0 hidden), where it was when it last started moving and when.
    on: bool,
    shown: i32,
    from: i32,
    t0: u64,
    pad: Pad,
    keys: Vec<(Rect, Key)>,
    /// The picture is to be drawn again.
    dirty: bool,
    /// The app's count of cursor moves (`Event::Input`): another one, and the word being typed is another.
    serial: u16,
    /// The words offered over the keys (text in English; never a password), and the finger on one.
    suggest: Suggest,
    strip: bool,
    picking: Option<(u8, usize)>,
}

/// Haptic feedback (the vibration motor, `op::VIBRATE`): a key of the keyboard as a finger goes down on it, a navigation bar button as it is pressed (ms, percent).
const KEY_BUZZ: (u32, u8) = kbd::KEY_BUZZ;
const NAV_BUZZ: (u32, u8) = (20, 70);
/// The keyboard's fade: ticks to come in (eased out: quick, then settling) and to go (eased in: it leaves faster than it came), and how far it travels while it
/// fades, in percent of its height (it does not slide the whole way: mostly a fade, with a short rise).
const KB_IN_TICKS: u64 = 13;
const KB_OUT_TICKS: u64 = 10;
const KB_RISE_PCT: i32 = 33;
impl Ui {
    /// How high the keyboard's window is: its keys, and the handle's strip under them.
    fn kb_height(&self) -> i32 {
        kbd::keys_height(self.size.0) + self.gest_h + self.kb_strip()
    }

    /// How high the strip of words over the keys is (0: none).
    fn kb_strip(&self) -> i32 {
        if self.kb.strip { kbd::strip_height(self.size.0) } else { 0 }
    }

    /// An app started or stopped typing, in a field of `kind`, its cursor moved `serial` times.
    fn kb_want(&mut self, on: bool, kind: InputKind, serial: u16) {
        let other = on && (kind != self.kb.pad.layer.kind || serial != self.kb.serial);
        if other {
            self.kb.serial = serial;
            self.kb.suggest.forget();
            self.kb.dirty = true;
        }
        if on == self.kb.on {
            // (from one field to another of another kind, the keyboard up: the other keys)
            if on && kind != self.kb.pad.layer.kind {
                self.kb.pad.release();
                self.kb.pad.layer = Layer { lang: self.kb.pad.layer.lang, kind, extras: true, ..Layer::default() };
                self.kb_restrip();
            }
            return;
        }
        self.kb.on = on;
        // (back is "keyboard down" while it is up)
        if !self.hidden {
            self.draw_nav();
        }
        self.kb.pad.release();
        self.kb.picking = None;
        if on {
            self.kb.pad.layer = Layer { lang: self.kb.pad.layer.lang, kind, extras: true, ..Layer::default() };
            self.kb.dirty = true;
            self.kb_restrip();
        }
        self.kb.from = self.kb.shown;
        self.kb.t0 = ticks();
    }

    /// The strip of words comes or goes with the field and the layout; the window is as high as both.
    fn kb_restrip(&mut self) {
        let layer = self.kb.pad.layer;
        let strip = layer.kind == InputKind::Text && layer.lang == 0;
        if strip == self.kb.strip {
            return;
        }
        let up = self.kb.shown != 0 && self.kb.shown == self.kb_height();
        self.kb.strip = strip;
        self.kb.dirty = true;
        // (up and at rest: it grows or shrinks where it is)
        if up {
            let (w, h) = self.size;
            let full = self.kb_height();
            (self.kb.shown, self.kb.from) = (full, full);
            let _ = self.win.set_rect(self.kb.win, 0, h - full, w as u32, full as u32);
        }
    }

    /// The keyboard's next step: sliding, its picture, backspace repeating.
    fn kb_step(&mut self) {
        let (w, h) = self.size;
        let full = self.kb_height();
        let strip = self.kb_strip();
        if let Some(key) = self.kb.pad.tick(&self.kb.keys, ticks() * 10) {
            self.kb_send(key);
        }
        // (a held letter's accents came up)
        self.kb.dirty |= self.kb.pad.take_changed();
        if self.kb.dirty {
            self.kb.dirty = false;
            self.kb.keys = kbd::keys(self.kb.pad.layer, w);
            for k in &mut self.kb.keys {
                k.0.y += strip;
            }
            // (the system's one keyboard, `keyboard::Pad`, as the lock screen's is; its ground the whole window, the handle's strip under the keys too. It lies
            // over the app: the wallpaper is drawn under it, so that a pressed key's Magic is the wallpaper)
            let _ = self.win.magic_under(self.kb.win, true);
            let mut f = ui::Frame::new((w as u32, full as u32), (0, 0), self.theme).over_wallpaper();
            self.kb.pad.draw(&mut f, &self.kb.keys, Rect::new(0, 0, w, full));
            // (a held letter's accents reach up over the strip: the words make room)
            if strip > 0 && !self.kb.pad.choosing() {
                let words = self.kb.suggest.words();
                suggest::draw(&mut f, Rect::new(0, 0, w, strip), &words, self.kb.picking.map(|p| p.1));
            }
            let _ = self.win.draw(self.kb.win, &f.into_list(), false);
        }
        let target = if self.kb.on { full } else { 0 };
        if self.kb.shown != target {
            // (`shown` is how far it has come, 0 to its height: the fade and the rise are both reckoned from it)
            let (span, on) = (if self.kb.on { KB_IN_TICKS } else { KB_OUT_TICKS }, self.kb.on);
            let k = (ticks().saturating_sub(self.kb.t0) * 1000 / span).min(1000) as i32;
            let e = if on { metallium_window::ui::ease_out(k) } else { 1000 - metallium_window::ui::ease_out(1000 - k) };
            self.kb.shown = self.kb.from + (target - self.kb.from) * e / 1000;
            if self.kb.shown == 0 {
                let _ = self.win.set_rect(self.kb.win, 0, 0, 0, 0);
            } else {
                let p = self.kb.shown.clamp(0, full) * 1000 / full.max(1); // 0..1000
                // the fade: smooth at both ends (smoothstep); going, it is gone a little before it is down
                let q = if on { p } else { (p * 13 / 10 - 300).clamp(0, 1000) };
                let a = q * q * (3000 - 2 * q) / 1_000_000; // 0..1000
                let _ = self.win.set_fade(self.kb.win, (255 - 255 * a / 1000) as u8);
                // the rise: a third of its height, not the whole way
                let below = (full - self.kb.shown.clamp(0, full)) * KB_RISE_PCT / 100;
                let _ = self.win.set_rect(self.kb.win, 0, h - full + below, w as u32, full as u32);
            }
        }
    }

    fn kb_moving(&self) -> bool {
        self.kb.shown != if self.kb.on { self.kb_height() } else { 0 } || self.kb.pad.repeating()
    }

    /// What a key does: its key code to the app typing, and the keyboard's layer after it.
    fn kb_send(&mut self, key: Key) {
        let before = self.kb.pad.layer;
        if let Some((code, mods)) = self.kb.pad.press(key) {
            let _ = self.win.type_key(code, true, mods);
            let _ = self.win.type_key(code, false, mods);
        }
        if self.kb.strip {
            self.kb.suggest.typed(key, before.shift && !before.symbols);
            self.kb.dirty = true;
        }
        self.kb.dirty |= self.kb.pad.layer != before;
        if self.kb.pad.layer.lang != before.lang {
            self.kb.suggest.forget();
            self.kb_restrip();
        }
    }

    /// A word of the strip was tapped: what differs from what was typed is taken back, and the word typed, a space after it.
    fn kb_word(&mut self, i: usize) {
        let words = self.kb.suggest.words();
        let Some(word) = words.get(i) else { return };
        let (back, text) = self.kb.suggest.accept(word);
        let keys = core::iter::repeat_n((ui::keymap::BACKSPACE, 0), back).chain(text.chars().filter_map(ui::keymap::key_of));
        for (code, mods) in keys {
            let _ = self.win.type_key(code, true, mods);
            let _ = self.win.type_key(code, false, mods);
        }
        self.kb.dirty = true;
    }

    /// The navigation bar's back: the keyboard goes, and the app is sent Escape, which ends the typing in its field (so a tap on the field brings the keyboard
    /// back, as it would after Escape on a hardware keyboard).
    fn kb_dismiss(&mut self) {
        let _ = self.win.type_key(ui::keymap::ESC, true, 0);
        let _ = self.win.type_key(ui::keymap::ESC, false, 0);
        self.kb_want(false, self.kb.pad.layer.kind, self.kb.serial);
    }

    /// A finger on the keyboard.
    fn kb_touch(&mut self, id: u8, phase: Phase, x: i32, y: i32) {
        let strip = self.kb_strip();
        // (a finger that went down on the strip is the strip's: a key's accents may reach up into it)
        if phase == Phase::Down && y < strip {
            let at = suggest::places(Rect::new(0, 0, self.size.0, strip)).iter().position(|r| r.contains(x, y));
            if let Some(i) = at.filter(|&i| i < self.kb.suggest.words().len()) {
                self.kb.picking = Some((id, i));
                self.kb.dirty = true;
                let _ = self.win.vibrate(KEY_BUZZ.0, KEY_BUZZ.1);
            }
            return;
        }
        if let Some((_, i)) = self.kb.picking.filter(|p| p.0 == id) {
            if matches!(phase, Phase::Up | Phase::Cancel) {
                self.kb.picking = None;
                self.kb.dirty = true;
                if phase == Phase::Up && y < strip {
                    self.kb_word(i);
                }
            }
            return;
        }
        let act = self.kb.pad.touch(&self.kb.keys, id, phase, x, y, ticks() * 10);
        if act.buzz {
            let _ = self.win.vibrate(KEY_BUZZ.0, KEY_BUZZ.1);
        }
        if let Some(key) = act.key {
            self.kb_send(key);
        }
        self.kb.dirty |= act.changed;
    }

    /// The action center's header (the date and the battery) is under the status bar's band; the quick actions under it, their names under them.
    /// How long the recording has run, in seconds (None: none runs).
    fn rec_secs(&self) -> Option<u32> {
        self.rec.as_ref().map(|r| ((ticks().saturating_sub(r.started)) / 100) as u32)
    }

    /// Ask for the battery; a change shows in the bar and the action center.
    fn poll_battery(&mut self) {
        let now = self.win.battery().ok().flatten();
        if let Some(b) = now {
            match self.low.step(b.percent, b.charging || b.full) {
                bars::Warning::Show(p) => self.low_show(p),
                bars::Warning::Hide => self.low_hide(),
                bars::Warning::Keep => {}
            }
        }
        // (the percentage and the cable are what shows: the current changes all the time)
        let shown = |b: Option<Battery>| b.map(|b| (b.percent, b.charging, b.full));
        if shown(now) != shown(self.battery) {
            self.battery = now;
            self.dirty = true;
            self.redraw_bar();
        }
    }

    /// Draw the status bar again (the recording's time changed, or it began or ended).
    fn redraw_bar(&mut self) {
        if self.shade.is_none() && !self.hidden {
            let (w, _) = self.size;
            let _ = self.win.draw(self.bar, &status_bar(w, self.bar_h, &self.theme, self.online, self.rec_secs(), self.battery), false);
        }
    }

    /// Begin the screen recording: a new file in the shared media folder, and the window service told to copy the screen.
    fn rec_start(&mut self) {
        let _ = fs::create_dir("/data/media");
        let _ = fs::create_dir(REC_DIR);
        // (the first version's files, one file of at most 16 MiB each, are no use any more)
        if let Ok(d) = fs::read_dir(REC_DIR) {
            for e in d.iter().filter(|e| e.name.starts_with("REC_") && e.name.ends_with(".mrec") && e.name.matches('_').count() == 1) {
                let _ = fs::remove_file(&format!("{REC_DIR}/{}", e.name));
            }
        }
        let last = fs::read_dir(REC_DIR).map(|d| d.into_iter().filter_map(|e| e.name.strip_prefix("REC_")?.split('_').next()?.parse::<u32>().ok()).max().unwrap_or(0)).unwrap_or(0);
        let number = last + 1;
        let (mem, size) = match self.win.capture_on(self.bar) {
            Ok(v) => v,
            Err(e) => {
                println!("[systemui] recording: the window service refused ({})", e.0);
                self.tiles[REC_TILE] = false;
                return;
            }
        };
        let Some(file) = rec_part_file(number, 0, size) else {
            println!("[systemui] recording: could not create the file");
            let _ = self.win.capture_off(self.bar);
            self.tiles[REC_TILE] = false;
            return;
        };
        let n = (size.0 * size.1) as usize;
        println!("[systemui] recording to {REC_DIR}/REC_{number:04} ({}x{})", size.0, size.1);
        // (the memory is zero before the first frame: whatever number comes first is new)
        self.rec = Some(Recorder { mem, size, file, number, part: 0, bytes: 16, seen: 0, first: None, started: ticks(), frames: 0, prev: alloc::vec![0u16; n], cur: alloc::vec![0u16; n], out: Vec::with_capacity(1 << 20), t_make: 0, t_write: 0, total: 0 });
        self.rec_shown = u32::MAX;
        self.redraw_bar();
    }

    /// End the screen recording (or a start that has not happened yet).
    fn rec_stop(&mut self) {
        self.rec_at = 0;
        self.tiles[REC_TILE] = false;
        if let Some(r) = self.rec.take() {
            let _ = self.win.capture_off(self.bar);
            let secs = ticks().saturating_sub(r.started) / 100;
            drop(r.file);
            let _ = fs::sync();
            println!("[systemui] recording ended: {} frames in {secs} s, {} KiB; making a frame {} ms, writing {} ms on average", r.frames, r.total / 1024, r.t_make / 1000 / r.frames.max(1) as u64, r.t_write / 1000 / r.frames.max(1) as u64);
            let _ = self.win.vibrate(25, 60);
        }
        self.dirty = true;
        self.redraw_bar();
    }

    /// Called often: begin a recording that is due, and write the frame the window service has copied since the last call, if there is one.
    fn rec_poll(&mut self) {
        use metallium_programs::io::Write;
        if self.rec_at != 0 && ticks() >= self.rec_at {
            self.rec_at = 0;
            self.rec_start();
        }
        let Some(r) = self.rec.as_mut() else { return };
        // SAFETY: `mem` is the capture memory the window service shares (mapped by `capture_on`, 8 header words and two pictures); it stays mapped while the capture runs.
        let seq = unsafe { core::ptr::read_volatile(r.mem as *const u32) };
        if seq == r.seen {
            return;
        }
        core::sync::atomic::fence(core::sync::atomic::Ordering::Acquire);
        let (w, h) = (r.size.0 as usize, r.size.1 as usize);
        // SAFETY: as above; the picture the header names is complete (the service wrote it before it changed the number), and the next one goes in the other half.
        let (t, px) = unsafe {
            let m = r.mem as *const u32;
            let half = (core::ptr::read_volatile(m.add(2)) & 1) as usize;
            (core::ptr::read_volatile(m.add(1)), core::slice::from_raw_parts(m.add(8 + half * w * h), w * h))
        };
        r.seen = seq;
        let t0 = metallium_programs::time::Instant::now();
        let first = *r.first.get_or_insert(t);
        for (o, p) in r.cur.iter_mut().zip(px) {
            *o = (((p >> 8) & 0xF800) | ((p >> 5) & 0x07E0) | ((p >> 3) & 0x001F)) as u16;
        }
        // the frame record: time, length (filled in below), then what changed since the last frame
        r.out.clear();
        r.out.extend_from_slice(&t.wrapping_sub(first).to_le_bytes());
        r.out.extend_from_slice(&[0; 4]);
        let n = r.cur.len();
        let mut i = 0;
        while i < n {
            let s = i;
            while i < n && r.cur[i] == r.prev[i] {
                i += 1;
            }
            let mut skip = i - s;
            while skip > 0xFFFF {
                r.out.extend_from_slice(&[0xFF, 0xFF, 0, 0]);
                skip -= 0xFFFF;
            }
            let l0 = i;
            while i < n && r.cur[i] != r.prev[i] && i - l0 < 0xFFFF {
                i += 1;
            }
            r.out.extend_from_slice(&(skip as u16).to_le_bytes());
            r.out.extend_from_slice(&((i - l0) as u16).to_le_bytes());
            for v in &r.cur[l0..i] {
                r.out.extend_from_slice(&v.to_le_bytes());
            }
        }
        let len = (r.out.len() - 8) as u32;
        r.out[4..8].copy_from_slice(&len.to_le_bytes());
        core::mem::swap(&mut r.cur, &mut r.prev);
        let t1 = metallium_programs::time::Instant::now();
        let mut ok = r.file.write_all(&r.out).is_ok();
        r.t_make += t1.duration_since(t0).as_micros() as u64;
        r.t_write += t1.elapsed().as_micros() as u64;
        r.total += r.out.len() as u64;
        r.bytes += r.out.len() as u64;
        r.frames += 1;
        if ok && r.bytes >= REC_PART {
            // (the next part goes on from this frame)
            r.part += 1;
            match rec_part_file(r.number, r.part, r.size) {
                Some(f) => {
                    r.file = f;
                    r.bytes = 16;
                }
                None => ok = false,
            }
        }
        if !ok {
            println!("[systemui] recording: writing failed after {} frames: the recording ends", r.frames);
            self.rec_stop();
        }
    }

    fn tiles_y(&self) -> i32 {
        self.bar_h + self.size.0 / 4
    }

    /// Where the notifications' heading is, the first notification's top, and "clear all" (the action center's own coordinates).
    fn notes_geom(&self) -> (i32, i32, Rect) {
        let w = self.size.0;
        let gap = (w - 4 * (w / 5)) / 5;
        let _ = gap;
        let (_, margin, _) = tile_geom(w);
        let y0 = self.slider().bottom() + 64;
        let b = ui::bounds(FaceId::Body, "Clear all");
        (y0, y0 + b.h + 40, Rect::new(w - margin - b.w - 30, y0 - 30, b.w + 60, b.h + 60))
    }

    /// A radio's tile held long enough: the action center closes and Settings comes to the front on that radio's page.
    fn step_hold(&mut self) {
        let Some((i, _, _, t0)) = self.held else { return };
        if ticks().saturating_sub(t0) < HOLD_TICKS {
            return;
        }
        self.held = None;
        self.pull = None;
        self.tap_at = None;
        let _ = self.win.vibrate(25, 60);
        let pane = self.shade_panes()[i];
        self.leave_for(Open::Page(if i == 1 { "page:bluetooth" } else { "page:wifi" }), pane);
    }

    /// Something on the action center opens an app: the center's pieces swing away as home's tiles do, the one at `chosen` last, and then it is opened.
    fn leave_for(&mut self, open: Open, chosen: Rect) {
        let Some(s) = self.shade else { return };
        let (w, h) = self.size;
        let (side, margin, gap) = tile_geom(w);
        let ty = self.tiles_y();
        let slider = self.slider();
        let (y0, y1, _) = self.notes_geom();
        let th = ui::bounds(FaceId::Title, "Ag").h;
        // the header, the quick actions, the brightness, the notifications' heading and each of them
        let mut pieces = alloc::vec![Rect::new(0, self.bar_h, w, ty - self.bar_h)];
        pieces.extend((0..TILES.len()).map(|i| Rect::new(margin + i as i32 * (side + gap), ty, side, side)));
        pieces.push(Rect::new(0, slider.y - th - 40, w, slider.h + th + 56));
        pieces.push(Rect::new(0, y0 - 16, w, y1 - y0 + 16));
        let notes = self.notes.len().min(10) as i32;
        pieces.extend((0..notes.max(1)).map(|i| Rect::new(0, y1 + i * NOTE_STEP, w, NOTE_H)));
        for (n, &r) in pieces.iter().enumerate() {
            let go = if n + 1 == pieces.len() { metallium_window::proto::op::LEAVE_GO } else { 0 };
            // (as a turnstile: the ones furthest from the hinge and highest first, the one touched after all the others)
            let delay = if r.intersect(&chosen) == chosen { 260 } else { 130 * (w - r.right()).max(0) / w + 60 * r.y / h };
            let _ = self.win.leave_tile(s, (r.x, r.y, r.w as u32, r.h as u32), delay as u64 | go);
        }
        if let Some(l) = self.ledge {
            let _ = self.win.set_rect(l, 0, 0, 0, 0);
        }
        self.leaving = Some(Leaving { open: Some((open, ticks() + WAVE_TICKS)), was: 0, until: 0 });
    }

    /// Open it. False when the system would not.
    fn open_now(&mut self, open: Open) -> bool {
        match open {
            // (`sends = app.settings` in the manifest)
            Open::Page(page) => {
                let intent = metallium_programs::intents::Intent::new("app.settings").to("settings").data(page).foreground(true);
                let r = metallium_programs::intents::send_through(metallium_programs::ability::PROGRAM_EP_SLOT, &intent);
                if let Err(e) = &r {
                    println!("[systemui] Settings did not take {page} ({e:?})");
                }
                r.is_ok()
            }
            Open::Notification(app, id) => {
                let r = metallium_programs::notifications::tap(metallium_programs::ctl::SHELL_CTL_SLOT, &app, id);
                match &r {
                    Ok(()) => println!("[systemui] notification of {app} opened"),
                    Err(e) => println!("[systemui] notification of {app} not opened ({e:?})"),
                }
                r.is_ok()
            }
        }
    }

    fn step_leave(&mut self) {
        let Some(mut l) = self.leaving.take() else { return };
        // (closed by hand meanwhile: that is the user's)
        if self.target == 0 {
            return;
        }
        let now = ticks();
        if let Some((open, at)) = l.open.take() {
            if now < at {
                l.open = Some((open, at));
            } else if self.open_now(open) {
                (l.was, l.until) = (self.win.app_shown().unwrap_or(0), now + LEAVE_MOST);
            } else {
                self.target = 0;
                return;
            }
            self.leaving = Some(l);
            return;
        }
        let is = self.win.app_shown().unwrap_or(0);
        if is != 0 && is != l.was {
            // (drawn: a moment for it to be on the screen's next picture, and no longer waiting for another)
            (l.was, l.until) = (0, l.until.min(now + LEAVE_SETTLE));
        }
        if now < l.until {
            self.leaving = Some(l);
            return;
        }
        // (gone at once: the pieces have left it black, and the app fades in from that)
        self.shade_h = 0;
        self.target = 0;
        self.dirty = true;
        self.place_shade();
    }

    /// A tap on the action center that was not a pull, at (x, y): on a notification it goes to its app (and the action center closes); on "clear all" every
    /// notification that can go, goes.
    fn shade_tap(&mut self, x: i32, y: i32) {
        use metallium_programs::{ctl::SHELL_CTL_SLOT, notifications};
        let (_, y1, clear) = self.notes_geom();
        if clear.contains(x, y) && self.notes.iter().any(|n| !n.ongoing) {
            for n in self.notes.iter().filter(|n| !n.ongoing) {
                let _ = notifications::dismiss(SHELL_CTL_SLOT, &n.app, n.id);
            }
            println!("[systemui] notifications cleared");
            return;
        }
        if y >= y1 {
            let i = ((y - y1) / NOTE_STEP) as usize;
            if (y - y1) % NOTE_STEP < NOTE_H && i < self.notes.len().min(10) {
                let n = &self.notes[i];
                let card = Rect::new(0, y1 + i as i32 * NOTE_STEP, self.size.0, NOTE_H);
                self.leave_for(Open::Notification(n.app.clone(), n.id), card);
            }
        }
    }

    /// The brightness bar (screen coordinates), under the quick actions: its whole width is where a finger sets it.
    fn slider(&self) -> Rect {
        let (w, _) = self.size;
        let (_, margin, _) = tile_geom(w);
        Rect::new(margin, self.tiles_y() + w / 5 + 130, w - 2 * margin, ui::slider_height())
    }

    /// A finger on the slider at `x`: the brightness follows it.
    fn slide_to(&mut self, x: i32) {
        let r = self.slider();
        let p = ((x - r.x) * 100 / r.w.max(1)).clamp(0, 100) as u8;
        if p == self.bright {
            return;
        }
        self.bright = p;
        // (the panel and the picture follow once per turn of the loop, in `flush`, not with every move the finger made meanwhile)
        self.bright_sent = false;
        self.dirty = true;
    }

    /// What the moves since the last turn changed: the brightness sent once, the shade drawn once.
    fn flush(&mut self) {
        if !self.bright_sent {
            self.bright_sent = true;
            let _ = self.win.brightness(Some(self.bright));
        }
        if let (true, Some(s)) = (self.dirty, self.shade) {
            let h = self.shade_h;
            self.draw_shade(s, h);
        }
    }

    /// How far down the shade reaches when it is open: the whole screen (its window starts under the status bar).
    fn full(&self) -> i32 {
        // (it ends above the navigation bar, which stays as it is: the ledge is its bottom edge)
        (self.size.1 - self.gest_h).max(self.size.1 / 2)
    }

    fn layout(&mut self) {
        let (w, h) = self.size;
        // (the band start leaves for it at the top)
        self.bar_h = bars::status_h(h);
        let _ = self.win.set_rect(self.bar, 0, 0, w as u32, self.bar_h as u32);
        let _ = self.win.draw(self.bar, &status_bar(w, self.bar_h, &self.theme, self.online, self.rec_secs(), self.battery), false);
        self.layout_gestures();
        // (no recents from before: a SystemUI started again (pushed, or after a crash) while recents showed would leave the window service showing cards, and the home
        // screen in one gets no touches)
        if self.recents.is_none() {
            let _ = self.win.show_app(0, None, 0, 0);
        }
        // (laid out again (a new look, say) while the bars are hidden over a full-screen app: hidden again)
        if self.hidden {
            self.hidden = false;
            self.place_bars();
        }
    }

    /// The gesture bar: the handle's strip at the bottom, the back strips along the sides between the bars (nothing drawn: they only catch the swipes),
    /// and the space they take for the apps' windows.
    fn layout_gestures(&mut self) {
        let (w, h) = self.size;
        // (the navigation bar's height: Android's 48 dp, about an eighteenth of a phone's screen)
        self.gest_h = bars::nav_h(h);
        let _ = self.win.set_rect(self.gest[0], 0, h - self.gest_h, w as u32, self.gest_h as u32);
        // (the handle's strip is there over the home screen too: up from it is recents from home; a swipe from a little higher is home's, the drawer)
        let _ = self.win.gesture_home(self.gest[0], true);
        // (no back swipes from the sides: the navigation bar's back button does it. The side strips stay, with no width, for their CONFIGURE, which says whether an
        // app is in front)
        self.side_strips(false);
        self.draw_nav();
        let _ = self.win.set_insets(self.bar_h as u32, self.gest_h as u32);
    }

    /// How long the bars show over a full-screen app after a swipe in from an edge (ticks of 10 ms), and how high the strips that catch that swipe are.
    const REVEAL_TICKS: u64 = 500;
    fn edge_h(&self) -> i32 {
        (self.size.1 / 60).max(24)
    }

    /// Whether the bars should be hidden now: a full-screen app is in front, no swipe showed them lately, and nothing of theirs is in use (the shade, a finger on a
    /// button, recents).
    fn want_hidden(&self) -> bool {
        self.fullscreen && ticks() >= self.reveal_until && self.shade.is_none() && self.pull.is_none() && self.shade_h == 0 && self.nav_down.is_none() && self.recents.is_none()
    }

    /// The bars follow `want_hidden`: hidden, each is a thin strip at its edge that draws nothing and only catches a swipe in; shown, as usual (over the app, which
    /// keeps the whole screen).
    fn place_bars(&mut self) {
        let hide = self.want_hidden();
        if hide == self.hidden {
            return;
        }
        self.hidden = hide;
        self.edge = None;
        if hide {
            let (w, h) = self.size;
            let e = self.edge_h();
            println!("[systemui] full screen: the bars hide");
            let _ = self.win.set_rect(self.bar, 0, 0, w as u32, e as u32);
            let _ = self.win.draw(self.bar, &CommandList::new(), false);
            let _ = self.win.set_rect(self.gest[0], 0, h - e, w as u32, e as u32);
            let _ = self.win.draw(self.gest[0], &CommandList::new(), false);
        } else {
            println!("[systemui] full screen: the bars show");
            self.layout();
        }
    }

    /// A finger on a hidden bar's strip (`which`: 0 the top, 1 the bottom; `y` in the strip's coordinates): in from the edge far enough, the bars show for a while.
    fn edge_touch(&mut self, which: usize, phase: Phase, y: i32) {
        match phase {
            Phase::Down => self.edge = Some((which, y)),
            Phase::Move => {
                let Some((w, y0)) = self.edge else { return };
                let inward = if w == 0 { y - y0 } else { y0 - y };
                if inward > self.edge_h() {
                    println!("[systemui] full screen: swipe in from the {}, the bars show for {} s", if w == 0 { "top" } else { "bottom" }, Self::REVEAL_TICKS / 100);
                    self.reveal_until = ticks() + Self::REVEAL_TICKS;
                    self.place_bars();
                }
            }
            _ => self.edge = None,
        }
    }

    fn draw_nav(&mut self) {
        let _ = self.win.draw(self.gest[0], &nav_bar(self.size.0, self.gest_h, &self.theme, self.nav_down, self.kb.on), false);
    }

    /// A navigation bar button tapped: back, home or recents (with the shade open each just closes the shade, as the gestures do).
    fn nav_button(&mut self, k: usize) {
        if self.shade.is_some() {
            println!("[systemui] nav: the shade closes");
            self.pull = None;
            self.target = 0;
            return;
        }
        let in_recents = self.recents.as_ref().is_some_and(|r| r.follow.is_none());
        match k {
            0 if self.kb.on => {
                println!("[systemui] nav: the keyboard goes down");
                self.kb_dismiss();
            }
            0 => {
                if in_recents {
                    println!("[systemui] nav: back from recents");
                    self.leave_recents();
                } else {
                    println!("[systemui] nav: back");
                    let _ = self.win.back();
                }
            }
            1 => {
                println!("[systemui] nav: home");
                // (already on the home screen: home closes what is open over it, the app drawer)
                if !self.in_app && self.recents.is_none() {
                    let _ = self.win.back();
                } else {
                    self.go_home();
                }
            }
            _ => {
                if in_recents {
                    // (recents again: back to the app it came from, as Android's button does)
                    println!("[systemui] nav: recents closes");
                    self.leave_recents();
                } else {
                    println!("[systemui] nav: recents");
                    self.start_recents(self.in_app);
                    if self.recents.is_some() {
                        self.place_cards();
                        self.show_recents();
                    }
                }
            }
        }
    }

    /// A finger on the navigation bar: a button lights while the finger is on it, and is pressed when the finger lifts still on it (no swipes: the buttons do
    /// what the swipes did). The side strips catch nothing (they have no width).
    fn gesture(&mut self, which: usize, phase: Phase, x: i32, y: i32) {
        if which != 0 {
            return;
        }
        let w = self.size.0.max(1);
        let button = |x: i32| ((x * 3 / w).clamp(0, 2)) as usize;
        match phase {
            Phase::Down => {
                self.nav_down = Some(button(x));
                self.swipe = Some((0, x, y));
                let _ = self.win.vibrate(NAV_BUZZ.0, NAV_BUZZ.1);
                self.draw_nav();
            }
            Phase::Move => {
                // (lit only while the finger is still on the button it went down on, and on the bar)
                let on = self.swipe.map(|(_, x0, _)| button(x0)).filter(|&k| k == button(x) && y >= -self.gest_h / 2);
                if on != self.nav_down {
                    self.nav_down = on;
                    self.draw_nav();
                }
            }
            Phase::Up => {
                let pressed = self.nav_down.take();
                self.swipe = None;
                self.draw_nav();
                if let Some(k) = pressed {
                    self.nav_button(k);
                }
            }
            Phase::Cancel => {
                self.swipe = None;
                if self.nav_down.take().is_some() {
                    self.draw_nav();
                }
            }
            _ => {}
        }
    }

    // ---- recents ----

    /// Where card `i` lies at rest with the row scrolled by `scroll`: the screen's shape at the system's card width (`recents_card_width`: the window service tells
    /// the windows in them how far a card has come by it), in the middle between the bars with room over it for the app's name; the cards side by side, the first in
    /// the middle, the next one's edge in sight.
    fn card_rect(&self, i: usize, scroll: i32) -> Rect {
        let (w, h) = self.size;
        let cw = metallium_window::proto::recents_card_width(w);
        let ch = cw * h / w.max(1);
        let name = self.name_h();
        let room = h - self.bar_h - self.gest_h;
        let top = self.bar_h + (room - ch - name).max(0) / 2 + name;
        Rect::new((w - cw) / 2 + i as i32 * self.card_step() - scroll, top, cw, ch)
    }

    fn card_step(&self) -> i32 {
        let w = self.size.0;
        metallium_window::proto::recents_card_width(w) + w / 22
    }

    /// How high the band over a card is, where its app's name goes.
    fn name_h(&self) -> i32 {
        ui::bounds(FaceId::Title, "Ag").h + 36
    }

    /// The apps' names over their cards, on recents' overlay (its coordinates start under the status bar): drawn again only when a card moved sideways. A card that
    /// is opening, or pulled away, has no name.
    fn draw_names(&mut self) {
        let bar = self.bar_h;
        let name_h = self.name_h();
        let rest_w = self.card_rect(0, 0).w;
        let rest_y = self.card_rect(0, 0).y;
        let w = self.size.0;
        let Some(r) = self.recents.as_mut() else { return };
        let Some(ov) = r.win else { return };
        if r.cards.is_empty() {
            return;
        }
        let lifted = r.lift.map(|l| l.0);
        let at: Vec<(usize, i32)> = r
            .cards
            .iter()
            .enumerate()
            .filter(|(i, c)| r.open.is_none() && lifted != Some(*i) && c.cur.w == rest_w && c.cur.y == rest_y && c.cur.right() > 0 && c.cur.x < w)
            .map(|(i, c)| (i, c.cur.x))
            .collect();
        if r.names == at {
            return;
        }
        let mut l = CommandList::new();
        for &(i, x) in &at {
            let Some(app) = r.cards[i].app.as_ref() else { continue };
            let name = app.name.clone();
            let b = ui::bounds(FaceId::Title, &name);
            let _ = l.push_clip(Rect::new(x, rest_y - bar - name_h, rest_w, name_h));
            text(&mut l, x, rest_y - bar - 18 - b.h, FaceId::Title, INK, 255, &name);
            let _ = l.pop_clip();
        }
        r.names = at;
        let _ = self.win.draw(ov, &l, false);
    }

    /// Recents comes, from the app in front (`in_app`) or from the home screen: the running apps as cards, the most recent (the one in front) first. With no app open it
    /// nothing happens.
    fn start_recents(&mut self, in_app: bool) {
        let apps = match metallium_programs::apps::recent() {
            Ok(v) => v,
            Err(e) => {
                println!("[systemui] recents: the program manager did not list the apps ({e:?})");
                return;
            }
        };
        if apps.is_empty() {
            // (nothing to show: the button does nothing)
            println!("[systemui] recents: no apps open");
            return;
        }
        let (w, h) = self.size;
        let full = Rect::new(0, 0, w, h);
        // (only the open apps: home is the navigation bar's circle. From an app its card shrinks out of the screen and the others come in from the right; from the
        // home screen the cards rise into their row)
        let cards = apps
            .into_iter()
            .enumerate()
            .map(|(i, app)| {
                let rest = self.card_rect(i, 0);
                let cur = if !in_app { Rect::new(rest.x, rest.y + h / 3, rest.w, rest.h) } else if i == 0 { full } else { Rect::new(rest.x + w, rest.y, rest.w, rest.h) };
                Card { app: Some(app), cur, sent: None }
            })
            .collect();
        self.recents = Some(Recents { cards, front: 0, from_home: !in_app, scroll: 0, scroll_to: 0, win: None, follow: None, open: None, lift: None, after: After::Nothing, touch: None, names: Vec::new() });
        // (a swipe from a side edge in recents moves the cards: the back strips are not there meanwhile)
        self.side_strips(false);
    }

    /// Where each card is going (or, while the handle's finger has them, where they are): told to the window service when it changed.
    fn place_cards(&mut self) {
        let Some(r) = self.recents.as_ref() else { return };
        let (w, h) = self.size;
        let full = Rect::new(0, 0, w, h);
        let lerp = |a: Rect, b: Rect, t: i32| Rect::new(a.x + (b.x - a.x) * t / 1000, a.y + (b.y - a.y) * t / 1000, a.w + (b.w - a.w) * t / 1000, a.h + (b.h - a.h) * t / 1000);
        let (follow, front) = (r.follow, r.front);
        let rects: Vec<Rect> = (0..r.cards.len())
            .map(|i| {
                let rest = self.card_rect(i, r.scroll);
                match follow {
                    // (the front card shrinks out of the whole screen with the finger; the others come in from the sides as it does)
                    Some(t) if i == front => lerp(full, rest, t),
                    Some(t) if i > front => Rect::new(rest.x + w * (1000 - t) / 1000, rest.y, rest.w, rest.h),
                    Some(t) => Rect::new(rest.x - w * (1000 - t) / 1000, rest.y, rest.w, rest.h),
                    None => r.cards[i].cur,
                }
            })
            .collect();
        let card_w = self.card_rect(0, 0).w;
        let Some(r) = self.recents.as_mut() else { return };
        for (c, rect) in r.cards.iter_mut().zip(rects) {
            c.cur = rect;
            // how far the card has come from the whole screen (thousandths): the corners come in with it. What the card shows (text, symbols, images) stays as it
            // is: it does not fade (the home screen's drawer, overview and menus still close as the card shrinks: `home.rs`, `*_in_card`)
            let k = ((w - rect.w) * 1000 / (w - card_w).max(1)).clamp(0, 1000);
            let fade = 0u8;
            if c.sent != Some((rect, fade)) {
                c.sent = Some((rect, fade));
                let radius = (CARD_RADIUS * k / 1000) as u8;
                let _ = self.win.show_app(c.task(), Some((rect.x, rect.y, rect.w.max(1) as u32, rect.h.max(1) as u32)), radius, fade);
            }
        }
    }

    /// The finger let go about the middle: recents stays, the cards settle in their row, and its overlay (for the touches) comes.
    fn show_recents(&mut self) {
        let (w, h) = self.size;
        let ov = match self.win.create(Kind::Overlay, (w as u32, h as u32), None) {
            Ok(o) => o,
            Err(_) => {
                let front = self.recents.as_ref().map_or(0, |r| r.front);
                return self.open_card(front, false);
            }
        };
        let _ = self.win.set_title(ov, "Recents");
        // (from under the status bar: a pull down from the top is the shade's, over recents too)
        let _ = self.win.set_rect(ov, 0, self.bar_h, w as u32, (h - self.bar_h).max(1) as u32);
        let _ = self.win.draw(ov, &CommandList::new(), false);
        if let Some(r) = self.recents.as_mut() {
            r.follow = None;
            r.win = Some(ov);
        }
    }

    /// Card `i` grows to the whole screen and its app (or the home screen) is in front (`launch`: it is asked for; the front card's is in front already).
    fn open_card(&mut self, i: usize, launch: bool) {
        let Some(r) = self.recents.as_mut() else { return };
        r.follow = None;
        r.lift = None;
        r.open = Some(i);
        r.after = After::Opened;
        // (what is on the screen after it: an app, or the home screen; the back strips do not say so when recents ends, they showed all through it)
        self.in_app = r.cards.get(i).is_some_and(|c| c.app.is_some());
        if launch || i != r.front {
            match r.cards.get(i).map(|c| c.app.as_ref()) {
                Some(Some(app)) => match metallium_programs::apps::launch(&app.id) {
                    Ok(()) => println!("[systemui] recents: {} in front", app.id),
                    Err(e) => println!("[systemui] recents: {} not brought back ({e:?})", app.id),
                },
                Some(None) => {
                    println!("[systemui] recents: home");
                    if !metallium_programs::ctl::home() {
                        println!("[systemui] the program manager did not take home");
                    }
                }
                None => {}
            }
        }
        self.drop_overlay();
        // the other cards go at once: the opening app's see-through controls (glass) would show them through itself while it grows over them
        let mut others = Vec::new();
        if let Some(r) = self.recents.as_mut().filter(|r| i < r.cards.len()) {
            let c = r.cards.remove(i);
            others = core::mem::replace(&mut r.cards, alloc::vec![c]);
            (r.open, r.front) = (Some(0), 0);
        }
        for c in others {
            let _ = self.win.show_app(c.task(), None, 0, 0);
        }
    }

    /// Recents is left without choosing a card: back to the app it came from, or home if it came from the home screen.
    fn leave_recents(&mut self) {
        match self.recents.as_ref().map(|r| (r.from_home, r.front)) {
            Some((false, front)) => self.open_card(front, true),
            _ => self.go_home(),
        }
    }

    fn drop_overlay(&mut self) {
        if let Some(o) = self.recents.as_mut().and_then(|r| r.win.take()) {
            self.win.destroy(o);
        }
    }

    /// Recents (or the cards following the finger) goes: the window service shows the screen as before.
    fn end_recents(&mut self) {
        self.finish_recents();
    }

    fn finish_recents(&mut self) {
        self.drop_overlay();
        if self.recents.take().is_some() {
            let _ = self.win.show_app(0, None, 0, 0);
            self.side_strips(true);
        }
    }

    /// The back strips along the sides: where they catch swipes, or (`on` false) nowhere (recents: its cards take the swipes from the edges).
    fn side_strips(&mut self, on: bool) {
        let (w, h) = self.size;
        // (always none now: the navigation bar's back button replaced the edge swipes)
        let _ = on;
        let edge = 0;
        let side_h = (h - self.bar_h - self.gest_h).max(1) as u32;
        let _ = self.win.set_rect(self.gest[1], 0, self.bar_h, edge as u32, side_h);
        let _ = self.win.set_rect(self.gest[2], w - edge, self.bar_h, edge as u32, side_h);
    }

    /// Home: the app in front goes to the background, and recents, if it showed, goes.
    fn go_home(&mut self) {
        self.end_recents();
        // (whatever recents left behind: the screen as it is, no cards)
        let _ = self.win.show_app(0, None, 0, 0);
        self.in_app = false;
        if !metallium_programs::ctl::home() {
            println!("[systemui] the program manager did not take home");
        }
    }

    /// A finger on recents' overlay (screen coordinates).
    fn recents_touch(&mut self, phase: Phase, x: i32, y: i32) {
        let step = self.card_step();
        let ch = self.card_rect(0, 0).h;
        let first_x = self.card_rect(0, 0).x;
        // (where the cards are now, for a tap)
        let rects: Vec<Rect> = self.recents.as_ref().map_or(Vec::new(), |r| (0..r.cards.len()).map(|i| self.card_rect(i, r.scroll)).collect());
        let Some(r) = self.recents.as_mut() else { return };
        if r.open.is_some() {
            return;
        }
        match phase {
            Phase::Down => r.touch = Some(RTouch { x0: x, y0: y, scroll0: r.scroll, what: None }),
            Phase::Move => {
                let Some(t) = r.touch.as_mut() else { return };
                let (dx, dy) = (x - t.x0, y - t.y0);
                if t.what.is_none() && (dx.abs() > SLOP || dy.abs() > SLOP) {
                    // (sideways moves the row; up or down on a card pulls it away)
                    t.what = Some(if dx.abs() >= dy.abs() { None } else { Some(((t.x0 - first_x + self.size.0 / 44 + r.scroll).div_euclid(step.max(1))) as usize).filter(|&i| i < r.cards.len()) });
                }
                match t.what {
                    Some(None) => {
                        let max = (r.cards.len() as i32 - 1).max(0) * step;
                        r.scroll = (t.scroll0 - dx).clamp(-step / 3, max + step / 3);
                        r.scroll_to = r.scroll;
                    }
                    // (the home screen's card is not closed: it stays where it is)
                    Some(Some(i)) if r.cards[i].app.is_some() => r.lift = Some((i, dy)),
                    Some(Some(_)) => {}
                    None => {}
                }
            }
            Phase::Up | Phase::Cancel => {
                let Some(t) = r.touch.take() else { return };
                match t.what {
                    Some(None) => {
                        let n = r.cards.len() as i32;
                        let i = ((r.scroll + step / 2).div_euclid(step.max(1))).clamp(0, (n - 1).max(0));
                        r.scroll_to = i * step;
                    }
                    Some(Some(i)) if r.cards[i].app.is_some() => {
                        // (swiped up or down far enough: away, off the top or the bottom; else it goes back)
                        let d = r.lift.map_or(0, |l| l.1);
                        if d.abs() > ch / 4 {
                            r.lift = Some((i, if d < 0 { -self.size.1 } else { self.size.1 }));
                            r.after = After::Closed(i);
                        } else {
                            r.lift = None;
                        }
                    }
                    Some(Some(_)) => {}
                    None if phase == Phase::Up => {
                        // a tap: on a card opens its app, elsewhere is home
                        let hit = rects.iter().position(|c| c.contains(x, y));
                        if let Some(i) = hit {
                            self.open_card(i, true);
                        } else {
                            println!("[systemui] recents: tap outside the cards, home");
                            self.go_home();
                        }
                    }
                    None => {}
                }
            }
            Phase::Hover => {}
        }
    }

    /// One step of recents' cards: each goes half of the way to where it is going; once they are there, what was waiting is done. True while something moves.
    fn step_recents(&mut self) -> bool {
        let (w, h) = self.size;
        let Some(r) = self.recents.as_mut() else { return false };
        if r.follow.is_some() {
            return true;
        }
        let ease = |a: i32, b: i32| if (b - a).abs() <= 6 { b } else { a + (b - a) / 2 };
        r.scroll = ease(r.scroll, r.scroll_to);
        let (scroll, open, lift) = (r.scroll, r.open, r.lift);
        let targets: Vec<Rect> = (0..r.cards.len())
            .map(|i| {
                if open == Some(i) {
                    return Rect::new(0, 0, w, h);
                }
                let mut t = self.card_rect(i, scroll);
                if let Some((j, dy)) = lift.filter(|l| l.0 == i) {
                    let _ = j;
                    t.y += dy;
                }
                t
            })
            .collect();
        let Some(r) = self.recents.as_mut() else { return false };
        let mut moving = r.scroll != r.scroll_to;
        for (c, t) in r.cards.iter_mut().zip(&targets) {
            let n = Rect::new(ease(c.cur.x, t.x), ease(c.cur.y, t.y), ease(c.cur.w, t.w), ease(c.cur.h, t.h));
            moving |= n != c.cur;
            c.cur = n;
        }
        // (a lifted card follows the finger exactly)
        if let (Some((i, _)), true) = (lift, r.touch.is_some()) {
            if let (Some(c), Some(t)) = (r.cards.get_mut(i), targets.get(i)) {
                c.cur = *t;
            }
        }
        self.place_cards();
        self.draw_names();
        if moving {
            return true;
        }
        let after = self.recents.as_ref().map_or(After::Nothing, |r| r.after);
        match after {
            After::Opened => self.end_recents(),
            After::Closed(i) => {
                let Some(r) = self.recents.as_mut() else { return false };
                r.after = After::Nothing;
                r.lift = None;
                if i < r.cards.len() && r.cards[i].app.is_some() {
                    let c = r.cards.remove(i);
                    // (the app recents came from is closed: leaving recents is home now)
                    if r.front == i {
                        r.from_home = true;
                    } else if r.front > i {
                        r.front -= 1;
                    }
                    let _ = self.win.show_app(c.task(), None, 0, 0);
                    if let Some(app) = c.app {
                        match metallium_programs::apps::close(&app.id) {
                            Ok(()) => println!("[systemui] recents: {} closed", app.id),
                            Err(e) => println!("[systemui] recents: {} not closed ({e:?})", app.id),
                        }
                    }
                }
                let step = self.card_step();
                let Some(r) = self.recents.as_mut() else { return false };
                if r.cards.is_empty() {
                    // (the last app is closed: home)
                    self.go_home();
                    return false;
                }
                r.scroll_to = r.scroll_to.min((r.cards.len() as i32 - 1) * step);
                return true;
            }
            After::Nothing => {}
        }
        false
    }

    /// The shade's window, made once (and drawn: its picture is the whole screen's worth, with the wallpaper in it) and then kept at no size while the shade is
    /// shut, so a pull neither makes it nor draws it again. It is `None` only if the window service refused it.
    /// The system's look, read again: if it is another, everything is drawn in it and it is kept for the next boot. Asked at a CONFIGURE and now and then, since
    /// a change whose notice was missed would otherwise stay missed, and the old look be what is kept and brought back.
    fn check_look(&mut self) {
        // (another time zone, told the same way: the bar's clock and the date are drawn again)
        if let Some(z) = self.win.time_zone(None).ok().filter(|&z| z != metallium_window::clock::zone_id()) {
            metallium_window::clock::set_zone(z);
            self.dirty = true;
        }
        let Ok(t) = self.win.theme() else { return };
        if t == self.theme {
            return;
        }
        keep_theme(&t);
        // (a language chosen: the keyboard starts in its layout; the layout key still goes round them all)
        if t.lang != self.theme.lang {
            self.kb.pad.layer.lang = layout_of(t.lang);
            self.kb.suggest.forget();
        }
        self.theme = t;
        self.dirty = true;
        self.kb.dirty = true;
        self.layout();
        // (shut, its picture is brought up to date now, as with a notification: the next pull shows the new colours from its start)
        if let Some(sh) = self.shade.or(self.parked) {
            let h = self.shade_h;
            self.draw_shade(sh, h);
        }
        self.draw_ledge();
    }

    fn make_shade(&mut self) -> Option<Window> {
        if let Some(s) = self.parked.take() {
            return Some(s);
        }
        let (w, _) = self.size;
        let s = self.win.create(Kind::Overlay, (w as u32, 0), None).ok()?;
        let _ = self.win.set_title(s, "Shade");
        // the compositor keeps the finished picture: from here on only the window's size changes while the shade moves
        let _ = self.win.set_layer(s, true);
        // (the picture is the whole screen's worth, made once; while the shade moves only how much of it shows changes)
        let _ = self.win.set_layer_rect_round(s, (0, 0, w as u32, self.full() as u32), 0);
        self.dirty = true;
        self.shade_pic = false;
        Some(s)
    }

    /// While the shade is shut and nothing else is going on: have its window made and drawn, so the first pull is as smooth as the rest.
    fn warm_shade(&mut self) {
        if self.shade.is_some() || self.parked.is_some() || self.shade_h != 0 || self.pull.is_some() {
            return;
        }
        let Some(s) = self.make_shade() else { return };
        let _ = self.win.set_rect(s, 0, 0, 0, 0);
        self.draw_shade(s, 0);
        self.parked = Some(s);
    }

    /// The shade's window follows `shade_h`: shown when it first reaches below the bar, parked (no size, picture kept) when it is back above it.
    fn place_shade(&mut self) {
        let (w, _) = self.size;
        let below = self.shade_h;
        if below < 8 {
            if let Some(s) = self.shade.take() {
                let _ = self.win.set_rect(s, 0, 0, 0, 0);
                if let Some(l) = self.ledge {
                    let _ = self.win.set_rect(l, 0, 0, 0, 0);
                }
                self.parked = Some(s);
                // the bar comes back
                self.layout();
            }
            return;
        }
        let s = match self.shade {
            Some(s) => s,
            None => match self.make_shade() {
                Some(s) => {
                    self.shade = Some(s);
                    self.shade_made = true;
                    s
                }
                None => return,
            },
        };
        // the action center covers the bar: the bar shows nothing meanwhile
        if self.shade_made {
            self.shade_made = false;
            let _ = self.win.draw(self.bar, &CommandList::new(), false);
        }
        let _ = self.win.set_rect(s, 0, 0, w as u32, below as u32);
        self.draw_shade(s, below);
        self.place_ledge(below);
    }

    /// The quick actions' squares and the brightness track: where the page is cut out and a glass pane blurs what is behind the shade.
    fn shade_panes(&self) -> Vec<Rect> {
        let w = self.size.0;
        let (side, margin, gap) = tile_geom(w);
        let ty = self.tiles_y();
        let mut panes: Vec<Rect> = (0..TILES.len()).map(|i| Rect::new(margin + i as i32 * (side + gap), ty, side, side)).collect();
        panes.push(self.slider());
        panes
    }

    /// The ledge: its own small window at the shade's lower edge (moved with it, so it rides the edge all the way down). A Magic strip with the grip, two short lines, in
    /// its middle; a tap on it closes the action center, a drag on it pulls the shade like any other.
    fn place_ledge(&mut self, below: i32) {
        let (w, _) = self.size;
        let lh = ledge_h(w);
        if self.ledge.is_none() {
            let Ok(l) = self.win.create(Kind::Overlay, (w as u32, lh as u32), None) else { return };
            let _ = self.win.set_title(l, "Ledge");
            self.ledge = Some(l);
            self.draw_ledge();
        }
        let Some(l) = self.ledge else { return };
        let was = self.ledge_y;
        self.ledge_y = (below - lh).max(0);
        let _ = self.win.set_rect(l, 0, self.ledge_y, w as u32, lh as u32);
        // (the wallpaper in it stays where it is on the screen, so it is drawn again where it moved to)
        if self.ledge_y != was {
            self.draw_ledge();
        }
    }

    fn draw_ledge(&mut self) {
        let Some(l) = self.ledge else { return };
        let (w, _) = self.size;
        let lh = ledge_h(w);
        let mut c = CommandList::new();
        // as the toolkit's Magic controls: the wallpaper, where it is on the screen, as Magic is
        let at = self.photo_at();
        let _ = c.blit_scaled(ImageId(wallpaper::PHOTO_ID), Rect::new(at.x, at.y - self.ledge_y, at.w, at.h), 0, 255);
        let _ = c.fill_round(Rect::new(0, 0, w, lh), 0, Theme::PLAIN, Theme::MAGIC_MARK as u32);
        let (gw, gt) = (lh * 3 / 2 + 12, 3);
        let gx = (w - gw) / 2;
        let _ = c.fill(Rect::new(gx, lh / 2 - gt - 1, gw, gt), INK);
        let _ = c.fill(Rect::new(gx, lh / 2 + 2, gw, gt), INK);
        let _ = self.win.draw(l, &c, false);
    }

    fn draw_shade(&mut self, s: Window, h: i32) {
        let (w, _) = self.size;
        let _ = h;
        // the picture is laid out for the full height and drawn once: while it moves only the window's size changes
        if !self.dirty || self.leaving.is_some() {
            return;
        }
        // (a picture the window already has is not drawn again while the finger or the animation moves the shade: that is a whole screen of pixels for the GPU in the middle
        // of the pull, and a notification that changed meanwhile can wait the few frames until it stops)
        if self.shade_pic && (self.pull.is_some() || self.shade_h != self.target) {
            return;
        }
        let t0 = ticks();
        self.dirty = false;
        self.shade_pic = true;
        let t = self.theme;
        let fh = self.full();
        // (the toolkit's frame: the slider and the cards below are the toolkit's, as the apps have them)
        let mut f = ui::Frame::new((w as u32, fh as u32), (0, 0), t);
        let mut l = f.list();
        // the page is dark except for the quick actions and the brightness track, which show the wallpaper (not what is behind the shade)
        let panes = self.shade_panes();
        // the wallpaper across the whole picture first, the dark page over all of it but the cut-outs
        let _ = l.blit_scaled(ImageId(wallpaper::PHOTO_ID), self.photo_at(), 0, 255);
        fill_except(&mut l, Rect::new(0, 0, w, fh), &panes, BG);
        let (side, gap, tile_gap) = tile_geom(w);
        // the header: the time, large, and the date under it (when the system knows it) at the left; the battery at the right
        let ((hh, mm), date) = now();
        let clock = format!("{hh:02}:{mm:02}");
        let cb = ui::bounds(FaceId::Display, &clock);
        let hy = self.bar_h + 30;
        f.hero(gap, hy, &clock, &date.map(date_text).unwrap_or_default());
        let bh = ui::bounds(FaceId::Title, "0").h;
        bars::battery(f.list(), w - gap, hy + (cb.h - bh) / 2, bh, FaceId::Body, self.battery);
        // the quick actions: squares, Magic (the blurred wallpaper as Magic is) when on, grey when off; the toolkit's symbol in each and its name along its bottom edge
        let ty = self.tiles_y();
        let cap = ui::bounds(FaceId::Caption, "Ag").h;
        for (i, (name, icon)) in TILE_LOOKS.iter().enumerate() {
            let r = Rect::new(gap + i as i32 * (side + tile_gap), ty, side, side);
            // (on: the blurred backdrop, which shows in the square's cut-out; off: grey over it)
            let on = self.tiles[i];
            let (color, alpha) = match on {
                true => (Theme::PLAIN, Theme::MAGIC_MARK as u32),
                false => (ui::CONTROL, 255),
            };
            let _ = f.list().fill_round(r, 0, color, alpha);
            let is = side * 2 / 5;
            f.icon(Rect::new(r.x + (side - is) / 2, r.y + (side - cap - 16 - is) / 2 + 4, is, is), *icon, if on { Ink::Primary } else { Ink::Secondary });
            let l = f.list();
            let _ = l.push_clip(Rect::new(r.x + 8, r.y, r.w - 16, r.h));
            let b = ui::bounds(FaceId::Caption, name);
            text(l, r.x + ((side - b.w) / 2).max(10), r.y + side - cap - 16, FaceId::Caption, INK, if on { 255 } else { 190 }, name);
            let _ = l.pop_clip();
        }
        // the brightness, as a slider in Settings: its name at the left, the value at the right, the toolkit's slider under them (a hole to the photo, which is under this picture)
        f = f.over_wallpaper();
        let r = self.slider();
        let (th, body) = (ui::bounds(FaceId::Title, "Ag").h, ui::bounds(FaceId::Body, "Ag").h);
        f.text(r.x, r.y - th - 28, FaceId::Title, Ink::Primary, "Brightness");
        f.text_right(r.right(), r.y - th - 28 + (th - body) * 2 / 3, FaceId::Body, Ink::Secondary, &format!("{} %", self.bright));
        f.slider(r, self.bright);
        // the notifications: a group's heading as Settings has them, "Clear all" at its right; each a card: its app (small), its title, its text
        let (y0, y1, clear) = self.notes_geom();
        f.heading(gap, y0, "Notifications");
        if self.notes.iter().any(|n| !n.ongoing) {
            f.text_right(clear.right() - 30, y0, FaceId::Body, Ink::Secondary, "Clear all");
        }
        if self.notes.is_empty() {
            f.text(gap, y1 + 8, FaceId::Body, Ink::Dim, "No new notifications");
        }
        for (i, n) in self.notes.iter().take(10).enumerate() {
            let y = y1 + i as i32 * NOTE_STEP;
            f.card(Rect::new(gap, y, w - 2 * gap, NOTE_H));
            let x = gap + 24;
            let _ = f.list().push_clip(Rect::new(x, y, w - 2 * x, NOTE_H));
            f.heading(x, y + 16, &n.app);
            f.text(x, y + 58, FaceId::Title, Ink::Primary, &n.title);
            if !n.text.is_empty() {
                f.text(x, y + 116, FaceId::Body, Ink::Secondary, &n.text);
            }
            let _ = f.list().pop_clip();
        }
        let _ = self.win.draw(s, &f.into_list(), false);
        println!("[systemui] shade picture drawn in {} ticks (shade {} of {}, {} notifications)", ticks() - t0, self.shade_h, self.full(), self.notes.len());
    }

    /// Where the wallpaper lies on the screen (covering it).
    fn photo_at(&self) -> Rect {
        let (w, sh) = self.size;
        let (iw, ih) = if w * wallpaper::PHOTO_H >= sh * wallpaper::PHOTO_W { (w, w * wallpaper::PHOTO_H / wallpaper::PHOTO_W) } else { (sh * wallpaper::PHOTO_W / wallpaper::PHOTO_H, sh) };
        Rect::new((w - iw) / 2, (sh - ih) / 2, iw, ih)
    }

    fn refresh_notes(&mut self) {
        let Some(b) = &self.board else { return };
        let seq = b.sequence();
        if seq != self.seen && seq & 1 == 0 {
            self.seen = seq;
            self.notes = b.snapshot();
            self.dirty = true;
            // (shut, its picture is brought up to date now, not in the middle of the next pull)
            if let Some(s) = self.shade.or(self.parked) {
                let h = self.shade_h;
                self.draw_shade(s, h);
            }
        }
    }

    /// One animation step (or none): the shade moves half of the way to where it is going.
    fn step(&mut self) -> bool {
        if self.pull.is_some() || self.shade_h == self.target {
            return false;
        }
        let d = self.target - self.shade_h;
        self.shade_h += if d.abs() <= 24 { d } else { d / 2 };
        if self.shade_h == self.target && self.target <= self.bar_h {
            self.shade_h = 0;
            self.target = 0;
        }
        self.place_shade();
        true
    }

    /// The program manager's next question, if one waits and none is on the screen.
    fn poll_ask(&mut self) {
        if self.ask.is_some() {
            return;
        }
        let Some((id, name, k, _)) = metallium_programs::ctl::prompt() else { return };
        let Some(p) = metallium_programs::permissions::Permission::from_index(k) else { return };
        let (w, h) = self.size;
        // a message box across the top (8.1's): a dark band the screen's width, the question, two outlined buttons
        let m = w / 20;
        let ch = (h / 4).max(520);
        let bh = card_button_height(h);
        let bw = (w - 3 * m) / 2;
        let by = ch - bh - m;
        let buttons = [Rect::new(m + bw + m, by, bw, bh), Rect::new(m, by, bw, bh)];
        println!("[systemui] asking: may {id} {}?", p.what());
        let Some(mut pop) = self.card_windows("Permission", ch) else { return };
        let win = pop.win;
        let (card, buttons) = (Rect::new(0, 0, w, pop.ch), buttons.map(|r| Rect::new(r.x, r.y + pop.pad, r.w, r.h)));
        self.ask = Some(Ask { pop, id, k, win, buttons, card, down: None, lines: [format!("Allow {name}"), format!("to {}?", p.what())] });
        self.draw_ask();
        // (the time counts from when the card is drawn)
        pop.t0 = ticks();
        if let Some(a) = self.ask.as_mut() {
            a.pop = pop;
        }
    }

    /// A card's windows, `ch` high and the status bar's height more (see [`Pop::pad`]): the beside, drawn here, then the card above it, both not yet shown.
    fn card_windows(&mut self, title: &str, ch: i32) -> Option<Pop> {
        let (w, h) = self.size;
        let pad = self.bar_h;
        // (everything above the navigation bar; the whole screen where a full screen app has that hidden)
        let wh = if self.hidden { h } else { (h - self.gest_h).max(1) };
        let ch = ch + pad;
        let beside = self.win.create(Kind::Overlay, (w as u32, wh as u32), None).ok()?;
        let _ = self.win.set_title(beside, "Beside");
        let _ = self.win.set_rect(beside, 0, 0, w as u32, wh as u32);
                // (nothing is drawn in it: the app shows as it is, and a touch beside the card lands here)
        let _ = self.win.draw(beside, &CommandList::new(), false);
        let Ok(win) = self.win.create(Kind::Overlay, (w as u32, ch as u32), None) else {
            self.win.destroy(beside);
            return None;
        };
        let _ = self.win.set_title(win, title);
        let _ = self.win.set_rect(win, 0, -(ch * KB_RISE_PCT / 100), w as u32, ch as u32);
        let _ = self.win.set_fade(win, 255);
        Some(Pop { win, ch, beside, pad, t0: ticks(), gone: None, settled: false })
    }

    /// Put a card's windows where they are now.
    fn card_move(&mut self, pop: Pop) {
        let (y, fade) = pop.at();
        let _ = self.win.set_rect(pop.win, 0, y, self.size.0 as u32, pop.ch as u32);
        let _ = self.win.set_fade(pop.win, fade);
    }

    fn card_destroy(&mut self, pop: Pop) {
        self.win.destroy(pop.win);
        self.win.destroy(pop.beside);
    }

    /// Whether a card is coming or going.
    fn cards_moving(&self) -> bool {
        self.vol.as_ref().is_some_and(|c| !c.pop.settled) || self.ask.as_ref().is_some_and(|c| !c.pop.settled) || self.low_warn.as_ref().is_some_and(|c| !c.pop.settled)
    }

    /// Each turn of the loop: a card that comes or goes is moved on; one that has gone is taken down.
    fn step_cards(&mut self) {
        if let Some(mut pop) = self.vol.as_ref().map(|c| c.pop).filter(|p| !p.settled) {
            pop.settled = pop.over();
            if pop.settled && pop.gone.is_some() {
                self.vol = None;
                self.card_destroy(pop);
            } else if let Some(c) = self.vol.as_mut() {
                c.pop = pop;
                self.card_move(pop);
            }
        }
        if let Some(mut pop) = self.ask.as_ref().map(|c| c.pop).filter(|p| !p.settled) {
            pop.settled = pop.over();
            if pop.settled && pop.gone.is_some() {
                self.ask = None;
                self.card_destroy(pop);
            } else if let Some(c) = self.ask.as_mut() {
                c.pop = pop;
                self.card_move(pop);
            }
        }
        if let Some(mut pop) = self.low_warn.as_ref().map(|c| c.pop).filter(|p| !p.settled) {
            pop.settled = pop.over();
            if pop.settled && pop.gone.is_some() {
                self.low_warn = None;
                self.card_destroy(pop);
            } else if let Some(c) = self.low_warn.as_mut() {
                c.pop = pop;
                self.card_move(pop);
            }
        }
    }

    fn draw_ask(&mut self) {
        let Some(a) = self.ask.as_ref() else { return };
        let (w, _) = self.size;
        let (m, card) = (w / 20, a.card);
        let mut f = ui::Frame::new((w as u32, card.h as u32), (0, 0), self.theme);
        let [no, yes] = a.buttons;
        f.card(card);
        text(f.list(), m, a.pop.pad + m, FaceId::Large, INK, 255, &a.lines[0]);
        text(f.list(), m, a.pop.pad + m + 90, FaceId::Large, INK, 255, &a.lines[1]);
        for (i, (r, s)) in [(no, "Don't allow"), (yes, "Allow")].into_iter().enumerate() {
            f.button(r, ui::Tone::Control, s, a.down == Some(i));
        }
        let _ = self.win.draw(a.win, &f.into_list(), false);
    }

    fn ask_touch(&mut self, phase: Phase, x: i32, y: i32) {
        let Some(a) = self.ask.as_mut().filter(|a| a.pop.gone.is_none()) else { return };
        let on = a.buttons.iter().position(|b| x >= b.x && x < b.x + b.w && y >= b.y && y < b.y + b.h);
        match phase {
            Phase::Down | Phase::Move => {
                if a.down != on {
                    a.down = on;
                    self.draw_ask();
                }
            }
            Phase::Up => {
                a.down = None;
                match on {
                    Some(i) => self.answer_ask(i == 1),
                    None => self.draw_ask(),
                }
            }
            _ => {
                a.down = None;
                self.draw_ask();
            }
        }
    }

    /// The question is answered (`allow`), and goes.
    fn answer_ask(&mut self, allow: bool) {
        let Some(a) = self.ask.as_mut().filter(|a| a.pop.gone.is_none()) else { return };
        println!("[systemui] {}: {}", a.id, if allow { "allowed" } else { "not allowed" });
        if !metallium_programs::ctl::answer(&a.id, a.k, allow) {
            println!("[systemui] the program manager did not take the answer");
        }
        a.down = None;
        a.pop.close();
    }

    /// A touch beside the card: the question goes without an answer.
    fn dismiss_ask(&mut self) {
        let Some(a) = self.ask.as_mut().filter(|a| a.pop.gone.is_none()) else { return };
        println!("[systemui] {}: not answered", a.id);
        if !metallium_programs::ctl::dismiss(&a.id, a.k) {
            println!("[systemui] the program manager did not take the answer");
        }
        a.down = None;
        a.pop.close();
    }

    /// Put the low battery warning up (or its new percentage on it).
    fn low_show(&mut self, percent: u8) {
        if let Some(a) = self.low_warn.take() {
            self.card_destroy(a.pop);
        }
        let (w, h) = self.size;
        let ch = (h / 6).max(360);
        let Some(mut pop) = self.card_windows("Battery low", ch) else { return };
        let win = pop.win;
        let m = w / 20;
        let bh = card_button_height(h);
        let bw = (w - 3 * m) / 2;
        println!("[systemui] battery low: {percent} %");
        self.low_warn = Some(LowWarn { pop, win, percent, size: (w, pop.ch), ok: Rect::new(w - m - bw, pop.ch - bh - m, bw, bh), down: false });
        self.draw_low();
        pop.t0 = ticks();
        if let Some(a) = self.low_warn.as_mut() {
            a.pop = pop;
        }
    }

    fn draw_low(&mut self) {
        let Some(a) = self.low_warn.as_ref() else { return };
        let (w, ch) = a.size;
        let m = w / 20;
        let mut f = ui::Frame::new((w as u32, ch as u32), (0, 0), self.theme);
        f.card(Rect::new(0, 0, w, ch));
        f.text(m, a.pop.pad + m, FaceId::Large, Ink::Primary, "Battery low");
        f.text(m, a.pop.pad + m + 90, FaceId::Body, Ink::Secondary, &format!("{} % left. Connect the charger.", a.percent));
        f.button(a.ok, ui::Tone::Control, "OK", a.down);
        let _ = self.win.draw(a.win, &f.into_list(), false);
    }

    fn low_touch(&mut self, phase: Phase, x: i32, y: i32) {
        let Some(a) = self.low_warn.as_mut().filter(|a| a.pop.gone.is_none()) else { return };
        let on = x >= a.ok.x && x < a.ok.x + a.ok.w && y >= a.ok.y && y < a.ok.y + a.ok.h;
        if phase == Phase::Up && on {
            self.low_hide();
            return;
        }
        let down = on && matches!(phase, Phase::Down | Phase::Move);
        if a.down != down {
            a.down = down;
            self.draw_low();
        }
    }

    fn low_hide(&mut self) {
        if let Some(a) = self.low_warn.as_mut() {
            a.down = false;
            a.pop.close();
        }
    }

    /// A volume key: one step, the panel shown; held down it repeats.
    fn vol_key(&mut self, code: u32, down: bool) {
        if !down {
            self.vol_hold = None;
            return;
        }
        let dir = if code == 115 { 1 } else { -1 };
        self.vol_step(dir);
        self.vol_hold = Some((dir, ticks() + VOL_HOLD));
    }

    fn vol_step(&mut self, dir: i32) {
        let Some(cur) = self.vol.as_ref().map(|v| v.level as u32).or_else(audio::master_volume) else { return };
        let now = (cur as i32 + dir * VOL_STEP).clamp(0, 100) as u8;
        if now as u32 != cur {
            let _ = audio::set_master_volume(now as u32);
        }
        self.vol_show(now);
    }

    /// The card with the level `level` (made first if it is not there): "volume" and the level, a slider under them.
    fn vol_show(&mut self, level: u8) {
        let (w, h) = self.size;
        let bh = (h / 9).max(200);
        if self.vol.is_none() {
            let Some(mut pop) = self.card_windows("Volume", bh) else { return };
            let win = pop.win;
            let m = w / 20;
            let track = Rect::new(m, pop.pad + bh * 3 / 5, w - 2 * m, ui::slider_height());
            self.vol = Some(Vol { pop, win, level, until: 0, track, touching: false });
            self.draw_vol();
            pop.t0 = ticks();
            if let Some(v) = self.vol.as_mut() {
                v.pop = pop;
            }
        }
        let Some(v) = self.vol.as_mut() else { return };
        v.pop.reopen();
        v.level = level;
        v.until = ticks() + VOL_SHOW;
        self.draw_vol();
    }

    fn draw_vol(&mut self) {
        let Some(v) = self.vol.as_ref() else { return };
        let (w, _) = self.size;
        let m = w / 20;
        let mut f = ui::Frame::new((w as u32, v.pop.ch as u32), (0, 0), self.theme);
        f.card(Rect::new(0, 0, w, v.pop.ch));
        let track = v.track;
        // (as a slider in Settings: what it sets at the left, its value at the right, the slider under them)
        let (th, bh2) = (ui::bounds(FaceId::Title, "Ag").h, ui::bounds(FaceId::Body, "Ag").h);
        let y = track.y - th - 28;
        f.text(m, y, FaceId::Title, Ink::Primary, "Volume");
        f.text_right(w - m, y + (th - bh2) * 2 / 3, FaceId::Body, Ink::Secondary, &format!("{} %", v.level));
        let at = self.photo_at();
        f.slider_magic(track, v.level, ImageId(wallpaper::PHOTO_ID), Rect::new(at.x, at.y, at.w, at.h));
        let _ = self.win.draw(v.win, &f.into_list(), false);
    }

    fn vol_touch(&mut self, phase: Phase, x: i32) {
        let Some(v) = self.vol.as_mut().filter(|v| v.pop.gone.is_none()) else { return };
        let tr = v.track;
        match phase {
            Phase::Down | Phase::Move => {
                v.touching = true;
                let level = ((x - tr.x) * 100 / tr.w.max(1)).clamp(0, 100) as u8;
                if level != v.level {
                    let _ = audio::set_master_volume(level as u32);
                }
                self.vol_show(level);
            }
            _ => {
                v.touching = false;
                v.until = ticks() + VOL_SHOW;
            }
        }
    }

    /// Each turn of the loop: a held volume key repeats, and the panel goes when its time is up.
    fn vol_tick(&mut self) {
        if let Some((dir, at)) = self.vol_hold {
            if ticks() >= at {
                self.vol_step(dir);
                self.vol_hold = Some((dir, ticks() + VOL_EVERY));
            }
        }
        if let Some(v) = self.vol.as_mut().filter(|v| !v.touching && ticks() >= v.until) {
            v.pop.close();
        }
    }

    fn event(&mut self, e: Event) {
        match e {
            Event::Key { code: c @ (114 | 115), down, .. } => self.vol_key(c, down),
            Event::Pointer { window, phase, x, .. } if self.vol.as_ref().is_some_and(|v| v.win.0 == window) => self.vol_touch(phase, x),
            // (a touch beside the card puts the card away: the volume, the low battery warning, a permission question, which then stays unanswered)
            Event::Pointer { window, phase: Phase::Down, .. } if self.ask.as_ref().is_some_and(|a| a.pop.beside.0 == window) => self.dismiss_ask(),
            Event::Pointer { window, phase: Phase::Down, .. } if self.vol.as_ref().is_some_and(|v| v.pop.beside.0 == window) => {
                if let Some(v) = self.vol.as_mut() {
                    v.pop.close();
                }
            }
            Event::Pointer { window, phase: Phase::Down, .. } if self.low_warn.as_ref().is_some_and(|a| a.pop.beside.0 == window) => self.low_hide(),
            Event::Pointer { window, phase, x, y, .. } if self.ask.as_ref().is_some_and(|a| a.win.0 == window) => self.ask_touch(phase, x, y),
            Event::Pointer { window, phase, x, y, .. } if self.low_warn.as_ref().is_some_and(|a| a.win.0 == window) => self.low_touch(phase, x, y),
            // (a button of the navigation bar while a question is up: the answer is no)
            Event::Pointer { window, phase: Phase::Down, .. } if self.ask.as_ref().is_some_and(|a| a.pop.gone.is_none()) && window == self.gest[0].0 => self.answer_ask(false),
            // (the bars hidden over a full-screen app: their strips only catch a swipe in from the edge)
            Event::Pointer { window, phase, y, .. } if self.hidden && (window == self.bar.0 || window == self.gest[0].0) => {
                self.edge_touch(if window == self.bar.0 { 0 } else { 1 }, phase, y);
            }
            // (the overlay is under the status bar: its y is the screen's less the bar)
            Event::Pointer { window, phase, x, y, .. } if self.recents.as_ref().is_some_and(|r| r.win.is_some_and(|o| o.0 == window)) => self.recents_touch(phase, x, y + self.bar_h),
            Event::Input { on, kind, serial } => self.kb_want(on, kind, serial),
            Event::Pointer { window, id, phase, x, y } if window == self.kb.win.0 => self.kb_touch(id, phase, x, y),
            Event::Pointer { window, phase, x, y, .. } if self.gest.iter().any(|g| g.0 == window) => {
                let which = self.gest.iter().position(|g| g.0 == window).unwrap_or(0);
                self.gesture(which, phase, x, y);
            }
            // (the back strips show only while an app is in front, or in recents: that is how the window service says an app is)
            Event::Configure { window, state, .. } if window == self.gest[1].0 => {
                if self.recents.is_none() {
                    self.in_app = state & 1 != 0;
                }
                // (a full-screen app came to the front, or went: the bars hide at once, or come back)
                let full = state & metallium_window::proto::STATE_FULLSCREEN != 0;
                if full != self.fullscreen {
                    println!("[systemui] full screen app in front: {full}");
                    self.fullscreen = full;
                    self.reveal_until = 0;
                }
            }
            Event::Configure { window, w, .. } if window == self.bar.0 && w > 0 => {
                // (Settings changed the brightness: the window service says so with a CONFIGURE; the shade's slider follows, and it is kept for the next boot here)
                if let Ok(b) = self.win.brightness(None) {
                    if b != self.bright && !self.sliding {
                        self.bright = b;
                        self.dirty = true;
                        make_data_dir();
                        let saved = fs::write(BRIGHTNESS_PATH, format!("{b}\n").as_bytes()).is_ok();
                        println!("[systemui] brightness {b} % (from Settings){}", if saved { ", saved" } else { " (not saved)" });
                    }
                }
                // (so does a new screen timeout: kept for the next boot)
                if let Ok(s) = self.win.screen_timeout(None) {
                    if fs::read_to_string(TIMEOUT_PATH).ok().and_then(|t| t.trim().parse::<u16>().ok()).unwrap_or(60) != s {
                        make_data_dir();
                        let saved = fs::write(TIMEOUT_PATH, format!("{s}\n").as_bytes()).is_ok();
                        println!("[systemui] screen timeout {s} s{}", if saved { ", saved" } else { " (not saved)" });
                    }
                }
                // (a new look comes with a CONFIGURE)
                self.check_look();
            }
            Event::Pointer { window, phase, x, y, .. } if window == self.bar.0 || self.shade.is_some_and(|s| s.0 == window) || self.ledge.is_some_and(|l| l.0 == window) => {
                // (the shade covers the screen from the top, the bar too, so a window's y is the screen's; the ledge's is counted from its own top)
                let on_ledge = self.ledge.is_some_and(|l| l.0 == window);
                let sy = if on_ledge { self.ledge_y + y } else { y };
                if self.leaving.is_some() {
                    return;
                }
                match phase {
                    Phase::Down => {
                        // (on the slider, a finger sets the brightness and does not move the shade)
                        if self.shade.is_some_and(|s| s.0 == window) && self.shade_h >= self.full() && self.slider().inflate(32).contains(x, y) {
                            self.sliding = true;
                            self.pull = None;
                            self.slide_to(x);
                            return;
                        }
                        // (at a side edge of the open shade: back, as from the gesture bar's side strips under it)
                        let (w, _) = self.size;
                        let edge = (w / 24).max(16);
                        if self.shade.is_some_and(|s| s.0 == window) && (x < edge || x >= w - edge) {
                            self.back_from = Some(x);
                            self.pull = None;
                            return;
                        }
                        self.pull = Some((sy, self.shade_h));
                        self.pull_v = 0;
                        if let Some(s) = self.shade {
                            if window == s.0 {
                                self.tap_at = Some((x, y));
                                // a tile toggles when it is touched
                                let (w, _) = self.size;
                                let (side, margin, gap) = tile_geom(w);
                                let ty = self.tiles_y();
                                let row_h = side + 80;
                                let hit = (0..TILES.len()).find(|&i| {
                                    let (tx, tyi) = (margin + (i % ROW) as i32 * (side + gap), ty + (i / ROW) as i32 * row_h);
                                    (tx..tx + side).contains(&x) && (tyi..tyi + side).contains(&y)
                                });
                                if let Some(i) = hit {
                                    if i == LOCK_TILE {
                                        // Lock: the lock screen comes up over everything. The action center closes behind it
                                        let bar = self.bar;
                                        self.pull = None;
                                        self.shade_h = 0;
                                        self.target = 0;
                                        self.place_shade();
                                        let r = self.win.lock(bar);
                                        if let Err(e) = r {
                                            println!("[systemui] {} refused: {}", TILES[i], e.0);
                                        }
                                        return;
                                    }
                                    if i == REC_TILE {
                                        // the screen recorder: the shade goes first, so that the recording does not begin with it, and a moment later the recording starts
                                        if self.rec.is_some() || self.rec_at != 0 {
                                            self.rec_stop();
                                        } else {
                                            self.rec_at = ticks() + 45;
                                            self.tiles[REC_TILE] = true;
                                            let _ = self.win.vibrate(25, 60);
                                            self.pull = None;
                                            self.shade_h = 0;
                                            self.target = 0;
                                            self.place_shade();
                                        }
                                        self.dirty = true;
                                        return;
                                    }
                                    if self.shade_h >= self.full() {
                                        self.held = Some((i, x, y, ticks()));
                                    }
                                }
                            }
                        }
                    }
                    Phase::Move if self.sliding => self.slide_to(x),
                    Phase::Move if self.held.is_some_and(|h| (x - h.1).abs() <= SLOP && (y - h.2).abs() <= SLOP) => {}
                    Phase::Move if self.back_from.is_some() => {}
                    Phase::Up | Phase::Cancel if self.back_from.is_some() => {
                        let (w, _) = self.size;
                        let x0 = self.back_from.take().unwrap_or(x);
                        if phase == Phase::Up && (x - x0).abs() > w / 10 && (x0 < w / 2) == (x > x0) {
                            println!("[systemui] gesture: back, the shade closes");
                            self.target = 0;
                        }
                    }
                    Phase::Up | Phase::Cancel if self.sliding => {
                        self.sliding = false;
                        make_data_dir();
                        let saved = fs::write(BRIGHTNESS_PATH, format!("{}\n", self.bright).as_bytes()).is_ok();
                        println!("[systemui] brightness {} %{}", self.bright, if saved { ", saved" } else { " (not saved)" });
                    }
                    Phase::Move => {
                        self.held = None;
                        if let Some((y0, h0)) = self.pull {
                            let h = (h0 + sy - y0).clamp(0, self.full());
                            if h != self.shade_h && (sy - y0).abs() > 6 {
                                self.pull_v = self.pull_v / 2 + (h - self.shade_h);
                                self.pull_at = ticks();
                                self.shade_h = h;
                                self.target = h;
                                self.place_shade();
                            }
                        }
                    }
                    Phase::Up | Phase::Cancel => {
                        if let Some((i, ..)) = self.held.take() {
                            if phase == Phase::Up {
                                self.tapped = Some(i);
                            }
                        }
                        let tap = self.tap_at.take();
                        if let (Some((tx, ty)), Some((_, h0)), Phase::Up) = (tap, self.pull, phase) {
                            if self.shade_h == h0 && h0 == self.full() {
                                self.shade_tap(tx, ty);
                            }
                        }
                        let ledge_tap = on_ledge && phase == Phase::Up && self.pull.is_some_and(|(_, h0)| h0 > 0 && self.shade_h == h0);
                        if let Some((_, h0)) = self.pull.take() {
                            // it settles where the finger was taking it: pulled down opens it, pushed up closes it (a touch that did not move leaves it as it was)
                            // The way the finger was going when it let go decides (a flick down opens, a flick up closes, so changing your mind half way works); a finger that
                            // was slow or had stopped lets it settle at the nearer end; a touch that did not move leaves it as it was.
                            let moved = self.shade_h - h0;
                            let v = if ticks().saturating_sub(self.pull_at) < 8 { self.pull_v } else { 0 };
                            self.pull_v = 0;
                            self.target = if moved == 0 {
                                if h0 > 0 { self.full() } else { 0 }
                            } else if v >= 3 {
                                self.full()
                            } else if v <= -3 {
                                0
                            } else if self.shade_h * 2 >= self.full() {
                                self.full()
                            } else {
                                0
                            };
                            if ledge_tap {
                                self.target = 0; // (a tap on the ledge closes it)
                            }
                            if self.target == 0 && self.shade_h == 0 {
                                return;
                            }
                            if self.shade_h == self.target {
                                self.place_shade();
                            }
                        }
                    }
                    Phase::Hover => {}
                }
            }
            _ => {}
        }
    }
}

fn setup() -> Option<(Windows, Ui)> {
    let win = metallium_window::os::connect()?;
    let (sw, sh) = win.screen();
    let bar = win.create(Kind::Overlay, (sw, 40), None).ok()?;
    let _ = win.set_title(bar, "Status bar");
    let gest = [win.create(Kind::Gesture, (0, 0), None).ok()?, win.create(Kind::Gesture, (0, 0), None).ok()?, win.create(Kind::Gesture, (0, 0), None).ok()?];
    // (the keyboard's height as it is made is what the apps are told it takes: its keys and the handle's strip, as `layout_gestures` reckons it)
    let kb_h = kbd::keys_height(sw as i32) + (sh as i32 / 18).max(48);
    let kb = Keyboard { win: win.create(Kind::Keyboard, (sw, kb_h as u32), None).ok()?, on: false, shown: 0, from: 0, t0: 0, pad: Pad::default(), keys: Vec::new(), dirty: true, serial: 0, suggest: Suggest::default(), strip: false, picking: None };
    let _ = win.set_title(kb.win, "Keyboard");
    let _ = metallium_programs::thread::Builder::new().spawn(|| loop {
        MIC_ON.store(metallium_programs::audio::recording(), core::sync::atomic::Ordering::Relaxed);
        metallium_programs::sleep(30);
    });
    let mut ui = Ui { kb, gest, gest_h: 0, swipe: None, nav_down: None, in_app: false, fullscreen: false, reveal_until: 0, hidden: false, edge: None, back_from: None, recents: None, ask: None, vol: None, vol_hold: None, theme: Theme::default(), win, bar, shade: None, size: (sw as i32, sh as i32), bar_h: 40, shade_made: false, ledge: None, ledge_y: 0, shade_pic: false, parked: None, pull_v: 0, pull_at: 0, shade_h: 0, target: 0, pull: None, tap_at: None, online: false, tiles: [false; TILES.len()], held: None, tapped: None, leaving: None, rec: None, rec_at: 0, rec_shown: 0, mic_shown: false, notes: Vec::new(), board: Shade::attach().ok(), seen: 1, dirty: true, battery: None, low: Default::default(), low_warn: None, bright: 100, bright_sent: true, sliding: false };
    // the brightness kept from before (set again: the compositor starts at full), or the compositor's
    let kept = fs::read_to_string(BRIGHTNESS_PATH).ok().and_then(|t| t.trim().parse::<u8>().ok()).filter(|p| *p <= 100);
    ui.bright = match kept {
        Some(p) => {
            println!("[systemui] brightness {p} % kept from before");
            ui.win.brightness(Some(p)).unwrap_or(p)
        }
        None => ui.win.brightness(None).unwrap_or(100),
    };
    if let Some(s) = fs::read_to_string(TIMEOUT_PATH).ok().and_then(|t| t.trim().parse::<u16>().ok()) {
        let _ = ui.win.screen_timeout(Some(s));
    }
    // the look kept from before (Settings changed it), or the system's: put back only while the window service still has the system's own, since a look it has
    // already (SystemUI restarted, the service did not) is newer than any copy
    metallium_window::clock::set_zone(ui.win.time_zone(None).unwrap_or(0));
    let current = ui.win.theme().unwrap_or_default();
    if current == Theme::default() {
        if let Some(t) = kept_theme() {
            if ui.win.set_theme(&t).is_ok() {
                println!("[systemui] the look kept from before");
            }
        }
    } else if kept_theme() != Some(current) {
        keep_theme(&current);
    }
    ui.theme = ui.win.theme().unwrap_or_default();
    ui.kb.pad.layer.lang = layout_of(ui.theme.lang);
    ui.layout();
    Some((win, ui))
}


impl UIAbility for SystemUi {
    fn on_create(&mut self, ctx: &AppContext) {
        ctx.spawn(async move {
            let (win, mut ui) = loop {
                match setup() {
                    Some(x) => break x,
                    None => async_rt::sleep(30).await,
                }
            };
            println!("[systemui] up on the window service (notification board {})", if ui.board.is_some() { "attached" } else { "not available" });
            // (what runs now and then, not on every pass: when it is next due, in ticks)
            let (mut notes_at, mut ask_at, mut bar_at, mut battery_at) = (0u64, 0u64, 0u64, 0u64);
            let (mut rejoin, mut rejoin_at) = (Rejoin::default(), 0u64);
            let mut look_at = 0u64;
            let (mut radios, mut radio_at) = (Radios::default(), 0u64);
            loop {
                // (short waits while the shade moves, longer ones at rest; an event ends any wait at once)
                let moving = ui.pull.is_some() || ui.shade_h != ui.target || ui.recents.is_some() || ui.kb_moving() || ui.vol.is_some() || ui.cards_moving();
                // (the parked shade is made after the last one went: at once, so a pull does not wait for it; the bars hide again when the reveal runs out)
                let due = ui.leaving.is_some() || (ui.shade.is_none() && ui.parked.is_none()) || (ui.fullscreen && ticks() < ui.reveal_until);
                // (a recording's frames come at most every CAPTURE_MIN_MS = 100 ms: a look every 50 ms misses none; the short wait is for the delay before it starts)
                let wait = if ui.cards_moving() { 1 } else if moving || ui.rec_at != 0 || due { 2 } else if ui.rec.is_some() { 5 } else { 25 };
                if let Ok(e) = timeout(wait, win.next_event()).await {
                    ui.event(e);
                    while let Some(e) = win.poll_event() {
                        ui.event(e);
                    }
                }
                ui.flush();
                ui.step_hold();
                ui.step_leave();
                ui.step();
                // (not as the keyboard is wanted: it comes first)
                if !moving && !ui.kb_moving() {
                    ui.warm_shade();
                }
                ui.rec_poll();
                if mic_on() != ui.mic_shown {
                    ui.mic_shown = mic_on();
                    ui.redraw_bar();
                }
                if let Some(s) = ui.rec_secs() {
                    if s != ui.rec_shown {
                        ui.rec_shown = s;
                        ui.redraw_bar();
                    }
                }
                ui.step_recents();
                ui.place_bars();
                ui.kb_step();
                ui.vol_tick();
                ui.step_cards();
                let now = ticks();
                if now >= notes_at {
                    notes_at = now + 50;
                    ui.refresh_notes();
                }
                if now >= battery_at {
                    battery_at = now + 200;
                    ui.poll_battery();
                }
                if let Some(i) = ui.tapped.take() {
                    let was = radios.airplane;
                    let on = ui.tiles[WIFI_TILE];
                    if let Some(want) = rejoin.wifi_on().and_then(|_| radios.tap(i, on)) {
                        rejoin.switch(want);
                        ui.tiles[WIFI_TILE] = want;
                        radios.until = now + RADIO_SETTLE;
                        ui.dirty = true;
                    } else if i == AIRPLANE_TILE && radios.airplane == was {
                        // (no Wi-Fi to switch: the mode is still the user's to set)
                        radios.airplane = !was;
                    }
                    ui.tiles[AIRPLANE_TILE] = radios.airplane;
                    ui.dirty = true;
                }
                // (the tiles follow the driver, whoever switched it: Settings does too)
                if now >= radio_at && now >= radios.until {
                    radio_at = now + 30;
                    if let Some(on) = rejoin.wifi_on() {
                        radios.airplane &= !on;
                        if (ui.tiles[WIFI_TILE], ui.tiles[AIRPLANE_TILE]) != (on, radios.airplane) {
                            (ui.tiles[WIFI_TILE], ui.tiles[AIRPLANE_TILE]) = (on, radios.airplane);
                            ui.dirty = true;
                        }
                    }
                }
                if now >= rejoin_at {
                    rejoin_at = now + 300;
                    rejoin.step(&ui.win, now);
                    let online = rejoin.connected();
                    // (each time: a window service started again, on a push, knows nothing)
                    let _ = ui.win.set_online(online);
                    if online != ui.online {
                        ui.online = online;
                        bar_at = now;
                    }
                }
                if now >= ask_at {
                    ask_at = now + 200;
                    ui.poll_ask();
                }
                // (not while the shade is down: the bar is cleared then, and drawing it again changes what is under the shade's kept picture, which is made again each time)
                if now >= look_at && ui.pull.is_none() {
                    look_at = now + 100;
                    ui.check_look();
                }
                if now >= bar_at && ui.shade.is_none() && !ui.hidden {
                    bar_at = now + 500;
                    let (w, _) = ui.size;
                    let _ = win.draw(ui.bar, &status_bar(w, ui.bar_h, &ui.theme, ui.online, ui.rec_secs(), ui.battery), false);
                }
            }
        });
    }
}

metallium_app!(SystemUi);
