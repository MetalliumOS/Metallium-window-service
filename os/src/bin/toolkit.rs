#![no_std]
#![no_main]
// Toolkit: every part of the system's UI toolkit (`metallium_window::ui`) on one page that scrolls, each drawn by the toolkit itself and working as it does in an app: the
// text field (the keyboard comes up), buttons (pressed while the finger is on them), checkboxes, the menu (from a button, and a long press on the card), a card, the tones, the ink
// strengths, the typefaces, the glyph shapes and the look as the user has set it. What a developer sees here is what their app gets.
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
use metallium_window::clock;
use metallium_window::os::app::{self, AppWindow, Dialog, Pick, Picked, View};
use metallium_window::proto::{Phase, Theme};
use metallium_window::ui::{self, Edit, Frame, Icon, Ink, Menu, Scroll, Stepper, TextField, Tone, Touch};

/// What can be touched on the page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Field,
    /// A button of the Buttons section: 0 Control, 1 Accent, 2 Card, 3 the large one.
    Button(u8),
    /// The button that opens a menu.
    MenuButton,
    /// The card (a long press: its menu).
    Card,
    /// The full screen button (`AppWindow::set_fullscreen`).
    Fullscreen,
    /// A switch of the Rows section (0 the first, 1 the second): a tap on its row turns it.
    Switch(u8),
    /// A check box of the Checkboxes section: a tap ticks it or not.
    Check(u8),
    /// Choosing things: one of the radio buttons, the dropdown, the stepper, the date, time and colour pickers.
    Radio(u8),
    Drop,
    Stepper,
    Date,
    Time,
    Color,
    /// The field of several lines; the buttons that open a dialog (0 asks, 1 only tells); an action icon's button.
    Area,
    Ask(u8),
    Action(u8),
    /// Files: pick a photo (`picker::pick_photo`), share a note (`picker::share`).
    Pick,
    Share,
}

/// Where the particles drift, in words (the look keeps it in steps of `Theme::DIRECTION_STEP` degrees).
fn direction(step: u8) -> &'static str {
    const NAMES: [&str; 8] = ["Up", "Up right", "Right", "Down right", "Down", "Down left", "Left", "Up left"];
    NAMES[((step as i32 * Theme::DIRECTION_STEP + 22) / 45 % 8) as usize]
}

const BUTTONS: [(&str, Tone); 4] = [("Control", Tone::Control), ("Strong", Tone::Accent), ("Card", Tone::Card), ("Large button", Tone::Accent)];

const SIZES: [&str; 3] = ["Small", "Medium", "Large"];
const FRUITS: [&str; 6] = ["Apple", "Banana", "Cherry", "Mango", "Orange", "Pear"];
const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

const ACTIONS: [(Icon, &str); 7] = [(Icon::Add, "Add"), (Icon::Delete, "Delete"), (Icon::Search, "Search"), (Icon::Share, "Share"), (Icon::Edit, "Edit"), (Icon::Close, "Close"), (Icon::Play, "Play")];

/// The dialog that asks.
const ASK_DELETE: u32 = 20;
const TELL: u32 = 21;

/// The pickers' tags.
const PICK_FRUIT: u32 = 10;
const PICK_DATE: u32 = 11;
const PICK_TIME: u32 = 12;
const PICK_COLOR: u32 = 13;

/// What has been chosen in "Choosing things".
struct Choices {
    size: u8,
    fruit: usize,
    count: u32,
    date: (i32, u32, u32),
    time: (u32, u32),
    color: u32,
}

impl Choices {
    /// With today's date and the time it is.
    fn new() -> Choices {
        let now = SystemTime::now().map_or(0, |t| t.unix_secs() as i64);
        let (date, time) = match now {
            0 => ((2027, 1, 1), (12, 0)),
            t => {
                let ((hh, mm), (y, m, d, _)) = clock::civil(clock::local(t));
                ((y as i32, m, d), (hh as u32, mm as u32))
            }
        };
        Choices { size: 1, fruit: 0, count: 3, date, time, color: 0x3366CC }
    }
}

/// The menus' tags.
const MENU_BUTTON: u32 = 1;
const MENU_CARD: u32 = 2;

struct ToolkitView {
    chosen: Choices,
    /// The field of several lines, and what came of the dialogs and the action buttons.
    note: TextField,
    /// How high the page was drawn last (smaller while the keyboard is up).
    page_h: i32,
    answered: String,
    acted: String,
    /// The finger on the number stepper, and where the stepper is (content coordinates).
    stepper: Stepper,
    stepper_at: Rect,
    /// The window (given once it is open: the menu button opens a menu through it).
    win: Rc<RefCell<Option<AppWindow>>>,
    field: TextField,
    /// What happened last (a button tapped, an item chosen, text sent), shown under the section it came from.
    said: [String; 3],
    /// What a finger is on now (lit while it stays there).
    pressed: Option<Target>,
    /// The two switches that work (the third row stays off and disabled, to show that look).
    switches: [bool; 2],
    /// The two check boxes that work.
    checks: [bool; 2],
    /// The photo picker was asked and has not answered yet; what came of the last pick or share.
    picking: bool,
    files_said: String,
    /// Where each thing was drawn last, in the content's own coordinates (as `Scroll` gives taps).
    hits: Vec<(Rect, Target)>,
    /// The scrolling page: where it is and how far it is scrolled.
    page: Rect,
    scroll: Scroll,
    /// How high the page's content is (from the last drawing).
    end: i32,
}

impl ToolkitView {
    /// What is at (x, y) of the content (as `Scroll` gives touches: from the page's left edge and the content's top).
    fn hit(&self, x: i32, y: i32) -> Option<Target> {
        self.hits.iter().find(|(r, _)| r.contains(x + self.page.x, y)).map(|&(_, t)| t)
    }

    /// A place of the page (x the window's, y the content's) on the screen (the window's coordinates).
    fn on_screen(&self, r: Rect) -> Rect {
        Rect::new(r.x, r.y + self.page.y - self.scroll.offset(), r.w, r.h)
    }

    /// One step of the number (-1, 0 or 1), kept from 0 to 99.
    fn step(&mut self, by: i32) {
        self.chosen.count = self.chosen.count.saturating_add_signed(by).min(99);
    }

    fn field_at(&self) -> Rect {
        self.hits.iter().find(|(_, t)| *t == Target::Field).map_or(Rect::default(), |&(r, _)| self.on_screen(r))
    }
}

/// How high a line of `face` is.
fn line_h(face: FaceId) -> i32 {
    ui::measure(face, "Ag").1
}

/// A section's heading at `y` (content coordinates, `top` the content's top on the screen); returns where the section's body starts.
fn heading(f: &mut Frame, x: i32, top: i32, y: i32, s: &str, m: i32) -> i32 {
    f.text(x, top + y, FaceId::Title, Ink::Dim, s);
    y + line_h(FaceId::Title) + m / 2
}

/// A line about what happened (dim), if anything did; returns where the next thing goes.
fn said(f: &mut Frame, x: i32, top: i32, y: i32, s: &str) -> i32 {
    if s.is_empty() {
        return y;
    }
    f.text(x, top + y + 12, FaceId::Body, Ink::Secondary, s);
    y + 12 + line_h(FaceId::Body)
}

/// The glyph shapes a typeface lacks, as the calculator draws them: −, +, ×, ÷ in a box `s` wide at (x, y).
fn glyph(f: &mut Frame, which: usize, x: i32, y: i32, s: i32) {
    let (ink, a) = (f.theme().ink, Ink::Primary.alpha(f.theme()));
    let (cx, cy, len, t) = (x + s / 2, y + s / 2, s * 5 / 10, (s / 14).max(4));
    let l = f.list();
    match which {
        0 => ui::glyph_bar(l, Rect::new(cx - len / 2, cy - t / 2, len, t), ink, a),
        1 => {
            ui::glyph_bar(l, Rect::new(cx - len / 2, cy - t / 2, len, t), ink, a);
            ui::glyph_bar(l, Rect::new(cx - t / 2, cy - len / 2, t, len), ink, a);
        }
        2 => {
            // (two bars crossing at 45 degrees: polygons)
            let (d, e) = (len * 707 / 2000, t * 707 / 2000);
            ui::polygon(l, &[(cx - d - e, cy - d + e), (cx - d + e, cy - d - e), (cx + d + e, cy + d - e), (cx + d - e, cy + d + e)], ink, a);
            ui::polygon(l, &[(cx + d - e, cy - d - e), (cx + d + e, cy - d + e), (cx - d + e, cy + d + e), (cx - d - e, cy + d - e)], ink, a);
        }
        _ => {
            ui::glyph_bar(l, Rect::new(cx - len / 2, cy - t / 2, len, t), ink, a);
            ui::glyph_dot(l, cx, cy - len / 3, t * 2 / 3 + 1, ink, a);
            ui::glyph_dot(l, cx, cy + len / 3, t * 2 / 3 + 1, ink, a);
        }
    }
}

impl View for ToolkitView {
    fn swipe(&mut self, dir: app::Swipe, _x: i32, _y: i32) -> bool {
        self.said[0] = String::from(if dir == app::Swipe::Left { "Swiped left" } else { "Swiped right" });
        true
    }

    fn draw(&mut self, f: &mut Frame) {
        let c = f.content();
        let top = f.title("Toolkit");
        let m = f.margin();
        // the page, down to the bottom of the safe part (above the keyboard while it shows)
        let safe = f.safe();
        self.page = Rect::new(c.x, top, c.w, (safe.y + safe.h - top).max(0));
        let page = self.page;
        let (w, gap) = (page.w, m / 2);
        let pressed = self.pressed;
        let switches = self.switches;
        let checks = self.checks;
        let (note, answered, acted) = (self.note.clone(), self.answered.clone(), self.acted.clone());
        // (a stepper held down steps again and again)
        let step = self.stepper.tick(ticks());
        self.step(step);
        let Choices { size, fruit, count, date, time, color } = self.chosen;
        let held = self.stepper.held();
        let mut stepper_at = self.stepper_at;
        let field = self.field.clone();
        let said_now = self.said.clone();
        let mut hits = Vec::new();
        let full = self.win.borrow().as_ref().is_some_and(|w| w.is_fullscreen());
        let mut scroll = self.scroll;
        // (the keyboard came up for the field of several lines, which is low on the page: it is scrolled into sight)
        if page.h != self.page_h {
            self.page_h = page.h;
            if let Some(&(r, _)) = self.hits.iter().find(|(_, t)| *t == Target::Area).filter(|_| self.note.wants_keyboard()) {
                scroll.set_bounds(page.h, self.end.max(1));
                scroll.reveal(r.y, r.h);
            }
        }
        // (the page's height is the last drawing's: it is drawn the same way each time)
        let mut end = 0;
        f.scrolled(page, &mut scroll, self.end.max(1), |f, top| {
            let x = page.x;
            let th = *f.theme();
            let mut y = 0;
            // (the page's places are kept in the content's coordinates, with x the window's: drawn at `top` down)
            let at = |r: Rect| Rect::new(r.x, top + r.y, r.w, r.h);

            // Text field
            y = heading(f, x, top, y, "Text field", m);
            let r = Rect::new(x, y, w, 130);
            f.text_field(at(r), &field, "Type here: the keyboard comes up");
            hits.push((r, Target::Field));
            y = said(f, x, top, y + r.h, &said_now[0]) + m * 2;

            // Buttons
            y = heading(f, x, top, y, "Buttons", m);
            let bw = (w - 2 * gap) / 3;
            for (i, (name, tone)) in BUTTONS.iter().take(3).enumerate() {
                let r = Rect::new(x + i as i32 * (bw + gap), y, bw, 110);
                f.button(at(r), *tone, name, pressed == Some(Target::Button(i as u8)));
                hits.push((r, Target::Button(i as u8)));
            }
            y += 110 + gap;
            let r = Rect::new(x, y, w, 140);
            f.button(at(r), BUTTONS[3].1, BUTTONS[3].0, pressed == Some(Target::Button(3)));
            hits.push((r, Target::Button(3)));
            y += r.h;
            f.text(x, top + y + 12, FaceId::Caption, Ink::Dim, "120 px or taller: a Large label, else Title");
            y += 12 + line_h(FaceId::Caption);
            y = said(f, x, top, y, &said_now[1]) + m * 2;

            // Full screen
            y = heading(f, x, top, y, "Full screen", m);
            let r = Rect::new(x, y, w, 110);
            f.button(at(r), if full { Tone::Accent } else { Tone::Control }, if full { "Leave full screen" } else { "Go full screen" }, pressed == Some(Target::Fullscreen));
            hits.push((r, Target::Fullscreen));
            y += r.h;
            f.text(x, top + y + 12, FaceId::Caption, Ink::Dim, "AppWindow::set_fullscreen: the bars hide; swipe in from an edge");
            y += 12 + line_h(FaceId::Caption) + m * 2;

            // Files
            if self.picking {
                if let Some(r) = metallium_programs::picker::picked() {
                    self.picking = false;
                    self.files_said = match r {
                        Some(n) => {
                            let len = metallium_programs::fs::metadata(&format!("/data/{n}")).map_or(0, |m| m.len);
                            format!("Picked {n}: {} KB, copied into this app's folder", len / 1024)
                        }
                        None => String::from("No photo chosen"),
                    };
                }
            }
            let files_said = self.files_said.clone();
            y = heading(f, x, top, y, "Files", m);
            let half = (w - m) / 2;
            let (r1, r2) = (Rect::new(x, y, half, 110), Rect::new(x + half + m, y, w - half - m, 110));
            f.button(at(r1), Tone::Control, "Pick a photo", pressed == Some(Target::Pick));
            f.button(at(r2), Tone::Control, "Share a note", pressed == Some(Target::Share));
            hits.push((r1, Target::Pick));
            hits.push((r2, Target::Share));
            y += 110;
            y = said(f, x, top, y, &files_said) + m * 2;

            // Menu
            y = heading(f, x, top, y, "Menu", m);
            let r = Rect::new(x, y, w, 110);
            f.button(at(r), Tone::Control, "Open a menu", pressed == Some(Target::MenuButton));
            hits.push((r, Target::MenuButton));
            y += r.h;
            f.text(x, top + y + 12, FaceId::Caption, Ink::Dim, "Or hold a finger on the card below");
            y += 12 + line_h(FaceId::Caption);
            y = said(f, x, top, y, &said_now[2]) + m * 2;

            // Card
            y = heading(f, x, top, y, "Card", m);
            let r = Rect::new(x, y, w, 260);
            f.card(at(r));
            hits.push((r, Target::Card));
            let p = 32;
            f.text(x + p, top + y + p, FaceId::Title, Ink::Primary, "A card");
            f.text(x + p, top + y + p + line_h(FaceId::Title) + 14, FaceId::Body, Ink::Secondary, "Groups things, as a notification");
            f.text(x + p, top + y + r.h - p - line_h(FaceId::Caption), FaceId::Caption, Ink::Dim, "Hold a finger here: its menu");
            y += r.h + m * 2;

            // Settings rows
            y = heading(f, x, top, y, "Rows, switch, slider", m);
            let rh = f.row_height();
            f.row(at(Rect::new(x, y, w, rh)), "A row", "That opens a page", "", true, false);
            y += rh;
            f.row(at(Rect::new(x, y, w, rh)), "A value", "With a summary", "42 %", false, false);
            y += rh;
            for (i, name) in ["A switch", "Another"].iter().enumerate() {
                let r = Rect::new(x, y, w, rh);
                let on = switches[i];
                f.switch_row(at(r), name, if on { "On: tap to turn it off" } else { "Off: tap to turn it on" }, on, true, pressed == Some(Target::Switch(i as u8)));
                hits.push((r, Target::Switch(i as u8)));
                y += rh;
            }
            f.switch_row(at(Rect::new(x, y, w, rh)), "Disabled", "Off, and cannot be used now", false, false, false);
            y += rh + m / 2;
            y += f.section(x, top + y, "A SECTION HEADING") + m / 2;
            f.slider(at(Rect::new(x, y, w, rh / 2)), 60);
            y += rh / 2 + m * 2;

            // Check boxes
            y = heading(f, x, top, y, "Checkboxes", m);
            for (i, name) in ["A checkbox", "Another"].iter().enumerate() {
                let r = Rect::new(x, y, w, 110);
                f.checkbox(at(r), name, checks[i], true, pressed == Some(Target::Check(i as u8)));
                hits.push((r, Target::Check(i as u8)));
                y += r.h;
            }
            f.checkbox(at(Rect::new(x, y, w, 110)), "Disabled, and cannot be ticked now", false, false, false);
            y += 110 + m * 2;

            // Choosing things
            y = heading(f, x, top, y, "Choosing things", m);
            let rh = f.row_height();
            for (i, name) in SIZES.iter().enumerate() {
                let r = Rect::new(x, y, w, 110);
                f.radio(at(r), name, size == i as u8, true, pressed == Some(Target::Radio(i as u8)));
                hits.push((r, Target::Radio(i as u8)));
                y += r.h;
            }
            let r = Rect::new(x, y + gap, w, rh);
            f.dropdown(at(r), "Fruit", FRUITS[fruit], true, pressed == Some(Target::Drop));
            hits.push((r, Target::Drop));
            y = r.y + r.h;
            let r = Rect::new(x, y, w, rh);
            f.stepper(at(r), "Number", &format!("{count}"), held);
            hits.push((r, Target::Stepper));
            stepper_at = r;
            y += r.h + gap;
            let (yy, mm, dd) = date;
            let buttons = [
                (format!("Date: {dd} {} {yy}", MONTHS[(mm as usize + 11) % 12]), Target::Date),
                (format!("Time: {:02}:{:02}", time.0, time.1), Target::Time),
                (format!("Colour: #{color:06X}"), Target::Color),
            ];
            for (label, t) in buttons {
                let r = Rect::new(x, y, w, 110);
                f.button(at(r), Tone::Control, &label, pressed == Some(t));
                hits.push((r, t));
                y += r.h + gap;
            }
            y += m * 2;

            // Text
            y = heading(f, x, top, y, "Text of several lines", m);
            let r = Rect::new(x, y, w, 320);
            f.text_field(at(r), &note, "A note: Enter starts a new line");
            hits.push((r, Target::Area));
            y += r.h + gap;
            y += f.paragraph(x, top + y, w, FaceId::Body, Ink::Secondary, "Frame::paragraph wraps a long text between words onto as many lines as it needs, and says how high it came out.") + gap;
            f.text_fit(x, top + y, w, FaceId::Body, Ink::Dim, "Frame::text_fit keeps to one line and cuts what is too long for it, like this sentence here");
            y += line_h(FaceId::Body) + m * 2;

            // Dialogs
            y = heading(f, x, top, y, "Dialog box", m);
            let half = (w - gap) / 2;
            for (i, name) in ["Ask something", "Tell something"].iter().enumerate() {
                let r = Rect::new(x + i as i32 * (half + gap), y, half, 110);
                f.button(at(r), Tone::Control, name, pressed == Some(Target::Ask(i as u8)));
                hits.push((r, Target::Ask(i as u8)));
            }
            y += 110;
            y = said(f, x, top, y, &answered) + m * 2;

            // Action icons
            y = heading(f, x, top, y, "Action icons", m);
            let iw = (w - 6 * gap / 2) / 7;
            for (i, (icon, _)) in ACTIONS.iter().enumerate() {
                let r = Rect::new(x + i as i32 * (iw + gap / 2), y, iw, iw);
                f.icon_button(at(r), *icon, pressed == Some(Target::Action(i as u8)));
                hits.push((r, Target::Action(i as u8)));
            }
            y += iw;
            y = said(f, x, top, y, &acted) + m * 2;

            // Tones
            y = heading(f, x, top, y, "Tones", m);
            for (row, press) in [false, true].iter().enumerate() {
                for (i, (name, tone)) in [("Control", Tone::Control), ("Strong", Tone::Accent), ("Card", Tone::Card)].iter().enumerate() {
                    let r = Rect::new(x + i as i32 * (bw + gap), y, bw, 120);
                    f.tile(at(r), *tone, *press);
                    let label = if *press { format!("{name}, pressed") } else { String::from(*name) };
                    let (lw, _) = ui::measure(FaceId::Caption, &label);
                    f.text(r.x + (r.w - lw) / 2, top + y + r.h + 10, FaceId::Caption, Ink::Secondary, &label);
                }
                y += 120 + 10 + line_h(FaceId::Caption) + if row == 0 { gap } else { 0 };
            }
            y += m * 2;

            // Ink
            y = heading(f, x, top, y, "Ink", m);
            for (name, ink) in [("Primary", Ink::Primary), ("Secondary", Ink::Secondary), ("Dim", Ink::Dim), ("Disabled", Ink::Disabled)] {
                f.text(x, top + y, FaceId::Large, ink, name);
                let note = match ink {
                    Ink::Primary => "titles, values",
                    Ink::Secondary => "text under a title",
                    Ink::Dim => "hints, labels",
                    Ink::Disabled => "what cannot be used now",
                };
                f.text_right(x + w, top + y + (line_h(FaceId::Large) - line_h(FaceId::Caption)) / 2, FaceId::Caption, Ink::Dim, &format!("{note}, {}", ink.alpha(&th)));
                y += line_h(FaceId::Large) + 18;
            }
            y += m * 2;

            // Typefaces
            y = heading(f, x, top, y, "Typefaces", m);
            for (name, face) in [("Display", FaceId::Display), ("Large", FaceId::Large), ("Title", FaceId::Title), ("Body", FaceId::Body), ("Caption", FaceId::Caption), ("Mono", FaceId::Mono)] {
                f.text(x, top + y, face, Ink::Primary, name);
                let hint = match face {
                    FaceId::Display => "screen titles, 30 sp",
                    FaceId::Large => "big titles, keys, 22 sp",
                    FaceId::Title => "headings, buttons, 17 sp",
                    FaceId::Body => "text, menus, 16 sp",
                    FaceId::Caption => "labels, 12 sp",
                    _ => "the terminal",
                };
                f.text_right(x + w, top + y + (line_h(face) - line_h(FaceId::Caption)) / 2, FaceId::Caption, Ink::Dim, hint);
                y += line_h(face) + 18;
            }
            y += m * 2;

            // Glyphs
            y = heading(f, x, top, y, "Glyph shapes", m);
            let gw = (w - 3 * gap) / 4;
            for i in 0..4 {
                let r = Rect::new(x + i as i32 * (gw + gap), y, gw, gw);
                f.tile(at(r), Tone::Card, false);
                glyph(f, i, r.x, top + r.y, gw);
            }
            y += gw;
            f.text(x, top + y + 12, FaceId::Caption, Ink::Dim, "Shapes the typeface lacks; they fade as text");
            y += 12 + line_h(FaceId::Caption) + m * 2;

            // The look
            y = heading(f, x, top, y, "The look", m);
            for line in ["A flat black page. Magic, the moving wallpaper, shows", "through headings, tiles, sliders and what is on.", "The user changes it in Settings, Look & feel."] {
                f.text(x, top + y, FaceId::Caption, Ink::Secondary, line);
                y += line_h(FaceId::Caption) + 6;
            }
            y += m;
            let colors = [("Ink", th.ink), ("Button", ui::CONTROL), ("Card", ui::CHROME), ("Pressed", Theme::PLAIN), ("Wallpaper, first colour", Theme::rgb(th.color_a)), ("Wallpaper, second colour", Theme::rgb(th.color_b))];
            for (name, color) in colors {
                let s = line_h(FaceId::Title) + 16;
                f.swatch(Rect::new(x, top + y, s, s), color, false);
                f.text(x + s + 24, top + y + 8, FaceId::Title, Ink::Primary, name);
                f.text_right(x + w, top + y + 8, FaceId::Title, Ink::Secondary, &format!("#{:06X}", color & 0xFF_FFFF));
                y += s + 16;
            }
            y += m / 2;
            let percent = |v: u32| if v == 0 { String::from("Still") } else { format!("{v} %") };
            let mut values = alloc::vec![
                ("Wallpaper smoothness", format!("{} %", th.wall_smooth)),
                ("Wallpaper speed", percent(th.wall_speed as u32)),
                ("Particles", String::from(if th.particles() { "On" } else { "Off" })),
            ];
            if th.particles() {
                let speed = if th.particle_speed == Theme::PARTICLES_STILL { 0 } else { th.particle_speed };
                values.extend([
                    ("Particle direction", String::from(direction(th.particle_direction))),
                    ("Particle speed", percent(speed as u32)),
                    ("Particle opacity", format!("{} %", th.particle_opacity)),
                    ("Particle blur", format!("{} %", th.particle_blur)),
                    ("Particle size", format!("{} %", th.particle_size)),
                ]);
            }
            for (name, v) in values {
                f.text(x, top + y, FaceId::Body, Ink::Secondary, name);
                f.text_right(x + w, top + y, FaceId::Body, Ink::Secondary, &v);
                y += line_h(FaceId::Body) + 14;
            }
            y += m;
            f.text(x, top + y, FaceId::Caption, Ink::Dim, "This page is a ui::Scroll: flick it");
            y += line_h(FaceId::Caption) + m;
            end = y;
        });
        self.scroll = scroll;
        self.hits = hits;
        self.stepper_at = stepper_at;
        // (the first drawing, or the page's height changed (a line about what happened came): drawn again at once with the right height)
        if self.end != end {
            self.end = end;
            if let Some(w) = self.win.borrow().as_ref() {
                w.invalidate();
            }
        }
    }

    fn animating(&self, now: u64) -> bool {
        self.scroll.moving(now) || self.stepper.held() != 0
    }

    fn answered(&mut self, tag: u32, ok: bool) {
        match (tag, ok) {
            (ASK_DELETE, true) => {
                self.note.clear();
                self.answered = String::from("Deleted");
            }
            (ASK_DELETE, false) => self.answered = String::from("Kept"),
            _ => self.answered = String::from("Closed"),
        }
    }

    fn picked(&mut self, tag: u32, value: Picked) {
        match (tag, value) {
            (PICK_FRUIT, Picked::Item(i)) => self.chosen.fruit = i,
            (PICK_DATE, Picked::Date { year, month, day }) => self.chosen.date = (year, month, day),
            (PICK_TIME, Picked::Time { hour, minute }) => self.chosen.time = (hour, minute),
            (PICK_COLOR, Picked::Color(c)) => self.chosen.color = c,
            _ => {}
        }
    }

    fn pointer(&mut self, id: u8, phase: Phase, x: i32, y: i32) -> bool {
        match self.scroll.pointer(self.page, id, phase, x, y, ticks()) {
            Touch::Down(cx, cy) => {
                if self.hit(cx, cy) == Some(Target::Stepper) {
                    self.stepper.press(self.stepper_at, cx + self.page.x, cy, ticks());
                }
                self.pressed = self.hit(cx, cy).filter(|t| matches!(t, Target::Ask(_) | Target::Action(_) | Target::Radio(_) | Target::Drop | Target::Stepper | Target::Date | Target::Time | Target::Color | Target::Button(_) | Target::MenuButton | Target::Fullscreen | Target::Pick | Target::Share | Target::Switch(_) | Target::Check(_)));
                self.pressed.is_some()
            }
            Touch::Scrolling => {
                self.pressed = None;
                self.stepper.cancel();
                true
            }
            Touch::Tap(cx, cy) => {
                self.pressed = None;
                let what = self.hit(cx, cy);
                // (a tap on the field starts typing there; anywhere else it stops)
                let fr = self.field_at();
                self.field.tap(fr, x, y);
                let nr = self.hits.iter().find(|(_, t)| *t == Target::Area).map_or(Rect::default(), |&(r, _)| self.on_screen(r));
                self.note.tap(nr, x, y);
                let step = self.stepper.release();
                self.step(step);
                let c = &self.chosen;
                let pick = match what {
                    Some(Target::Drop) => Some((PICK_FRUIT, Pick::List { title: String::from("Fruit"), items: FRUITS.iter().map(|&f| String::from(f)).collect(), chosen: c.fruit })),
                    Some(Target::Date) => Some((PICK_DATE, Pick::Date { year: c.date.0, month: c.date.1, day: c.date.2, first: 2000, last: 2099 })),
                    Some(Target::Time) => Some((PICK_TIME, Pick::Time { hour: c.time.0, minute: c.time.1 })),
                    Some(Target::Color) => Some((PICK_COLOR, Pick::Color { title: String::from("Colour"), rgb: c.color })),
                    _ => None,
                };
                if let (Some((tag, pick)), Some(w)) = (pick, self.win.borrow().as_ref()) {
                    w.pick(tag, pick);
                }
                if let (Some(Target::Ask(i)), Some(w)) = (what, self.win.borrow().as_ref()) {
                    match i {
                        0 => w.dialog(ASK_DELETE, Dialog::new("Delete the note?", "What is written in the field above is removed. It cannot be brought back.").ok("Delete").cancel("Keep")),
                        _ => w.dialog(TELL, Dialog::new("Saved", "A notice only tells something, and has one button.").notice()),
                    }
                }
                match what {
                    Some(Target::Action(i)) => self.acted = format!("Tapped: {}", ACTIONS[i as usize].1),
                    Some(Target::Radio(i)) => self.chosen.size = i,
                    Some(Target::Button(i)) => self.said[1] = format!("Tapped: {}", BUTTONS[i as usize].0),
                    Some(Target::Switch(i)) => self.switches[i as usize] = !self.switches[i as usize],
                    Some(Target::Check(i)) => self.checks[i as usize] = !self.checks[i as usize],
                    Some(Target::Fullscreen) => {
                        if let Some(w) = self.win.borrow().as_ref() {
                            w.set_fullscreen(!w.is_fullscreen());
                        }
                    }
                    Some(Target::Pick) => {
                        self.picking = metallium_programs::picker::pick_photo();
                        if !self.picking {
                            self.files_said = String::from("The picker did not start");
                        }
                    }
                    Some(Target::Share) => {
                        let text = if self.field.text().trim().is_empty() { "A note from Toolkit" } else { self.field.text().trim() };
                        let ok = metallium_programs::fs::write("/data/note.txt", text.as_bytes()).is_ok() && metallium_programs::picker::share("note.txt");
                        self.files_said = String::from(if ok { "Sharing note.txt" } else { "Could not share" });
                    }
                    Some(Target::MenuButton) => {
                        let r = self.hits.iter().find(|(_, t)| *t == Target::MenuButton).map(|&(r, _)| self.on_screen(r)).unwrap_or_default();
                        if let Some(w) = self.win.borrow().as_ref() {
                            w.show_menu((r.x + r.w / 2, r.y + r.h / 2), Menu::new(MENU_BUTTON).item("First item").item("Second item").item_if("Not now (disabled)", false));
                        }
                    }
                    _ => {}
                }
                true
            }
            Touch::None => {
                if matches!(phase, Phase::Up | Phase::Cancel) {
                    self.stepper.cancel();
                }
                if matches!(phase, Phase::Up | Phase::Cancel) && self.pressed.take().is_some() {
                    return true;
                }
                false
            }
        }
    }

    fn key(&mut self, code: u32, down: bool, mods: u32) -> bool {
        // (keys go to the field typed in)
        if self.note.is_focused() {
            return self.note.key(code, down, mods) != Edit::Ignored;
        }
        match self.field.key(code, down, mods) {
            Edit::Ignored => false,
            Edit::Submit => {
                let t = String::from(self.field.text().trim());
                self.said[0] = if t.is_empty() { String::from("Enter with nothing typed") } else { format!("Enter: \"{t}\"") };
                self.field.clear();
                true
            }
            Edit::Changed | Edit::Done => true,
        }
    }

    fn context_menu(&mut self, x: i32, y: i32) -> Option<Menu> {
        if !self.page.contains(x, y) {
            return None;
        }
        let (cx, cy) = (x - self.page.x, y - self.page.y + self.scroll.offset());
        match self.hit(cx, cy) {
            Some(Target::Card) => Some(Menu::new(MENU_CARD).item("Pin").item("Share").item("Delete")),
            _ => None,
        }
    }

    fn menu_chosen(&mut self, tag: u32, item: usize) -> bool {
        let names: &[&str] = if tag == MENU_CARD { &["Pin", "Share", "Delete"] } else { &["First item", "Second item", "Not now"] };
        let from = if tag == MENU_CARD { "the card's menu" } else { "the menu" };
        self.said[2] = format!("Chose \"{}\" from {from}", names.get(item).copied().unwrap_or("?"));
        true
    }
}

#[derive(Default)]
struct Toolkit {
    win: Option<AppWindow>,
}

impl UIAbility for Toolkit {
    fn on_create(&mut self, ctx: &AppContext) {
        println!("[toolkit] started");
        let slot = Rc::new(RefCell::new(None));
        let view = ToolkitView {
            win: slot.clone(),
            chosen: Choices::new(),
            note: TextField::multiline(400),
            page_h: 0,
            answered: String::new(),
            acted: String::new(),
            stepper: Stepper::default(),
            stepper_at: Rect::default(),
            field: TextField::with_max(80),
            said: [String::new(), String::new(), String::new()],
            pressed: None,
            switches: [true, false],
            checks: [true, false],
            picking: false,
            files_said: String::new(),
            hits: Vec::new(),
            page: Rect::default(),
            scroll: Scroll::new(),
            end: 0,
        };
        let w = app::open(ctx, "Toolkit", view);
        *slot.borrow_mut() = Some(w.clone());
        self.win = Some(w);
    }
    fn on_foreground(&mut self, _ctx: &AppContext) {
        println!("[toolkit] in front");
    }
}

metallium_app!(Toolkit);
