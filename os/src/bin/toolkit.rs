#![no_std]
#![no_main]
// Toolkit: every part of the system's UI toolkit (`metallium_window::ui`), each drawn by the toolkit itself and working as it does in an app, on four tabs that scroll:
// controls (buttons, menus, sheets, notices, checkboxes, pickers, dialogs), text (search and every kind of field, with its keyboard), lists (rows that swipe, are chosen
// together and dragged, a grid, a sideways strip, a picture to pinch) and the look (tones, inks, typefaces, the user's settings). What a developer sees here is what
// their app gets.
extern crate alloc;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use metallium_draw::{FaceId, ImageId, Rect};
use metallium_programs::app::*;
use metallium_programs::time::SystemTime;
use metallium_programs::*;
use metallium_window::clock;
use metallium_window::lang::{self, Lang};
use metallium_window::os::app::{self, AppWindow, Dialog, Pick, Picked, Sheet, View};
use metallium_window::proto::{Phase, Theme};
use metallium_window::ui::{self, Axis, DragAxis, Edit, Frame, Grid, HScroll, Icon, Ink, Menu, Reorder, Scroll, Selection, Stepper, SwipeRow, TabTouch, Tabs, TextField, Tone, Touch, Zoom};

/// What can be touched on a tab.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    /// A text field of the Text tab ([`SEARCH`] to [`NOTE`]); the cross of the search box; the password's Show button.
    Field(usize),
    ClearSearch,
    Reveal,
    /// A button of the Buttons section: 0 Control, 1 Accent, 2 Card, 3 the large one.
    Button(u8),
    /// The button that opens a menu; the ones that slide up a sheet and show a notice.
    MenuButton,
    SheetButton,
    NoticeButton,
    /// The card (a long press: its menu).
    Card,
    /// The full screen button (`AppWindow::set_fullscreen`).
    Fullscreen,
    /// The slider of the Rows section.
    Slider,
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
    /// The buttons that open a dialog (0 asks, 1 only tells); an action icon's button; the button that starts and stops the spinner.
    Ask(u8),
    Action(u8),
    Busy,
    /// Files: pick a photo (`picker::pick_photo`), share a note (`picker::share`).
    Pick,
    Share,
    /// Lists: a row, the buttons of one swiped open, the two under a selection; a cell of the grid, the strip, the picture.
    Row(usize),
    RowAction(usize, usize),
    SelectionDone,
    SelectionDelete,
    Cell(usize),
    Strip,
    Picture,
}

const TABS: [&str; 4] = ["Controls", "Text", "Lists", "Look"];
const CONTROLS: usize = 0;
const TEXT: usize = 1;
const LISTS: usize = 2;
const LOOK: usize = 3;

/// The text fields.
const SEARCH: usize = 0;
const LINE: usize = 1;
const PASSWORD: usize = 2;
const NUMBER: usize = 3;
const EMAIL: usize = 4;
const NOTE: usize = 5;

/// What the list starts with, and the actions of a row swiped open.
const ROWS: [&str; 5] = ["Inbox", "Holiday photos", "Shopping list", "Train tickets", "Old drafts"];
const ROW_ACTIONS: [Icon; 2] = [Icon::Share, Icon::Delete];
const CHIPS: [&str; 10] = ["All", "Today", "This week", "Photos", "Videos", "Music", "Documents", "Downloads", "Shared", "Archive"];
/// The picture of the Lists tab: its number among the window's images, and its size.
const PICTURE: u32 = 1;
const PICTURE_SIZE: (i32, i32) = (240, 160);
/// How wide a chip of the strip is, and how far apart they are.
const CHIP_W: i32 = 260;
const CHIP_GAP: i32 = 16;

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

/// The menus' tags (a field's menu: `MENU_FIELD` + which), and the sheet's.
const MENU_BUTTON: u32 = 1;
const MENU_CARD: u32 = 2;
const MENU_FIELD: u32 = 30;
const SHEET: u32 = 3;
const SHEET_ITEMS: [(Icon, &str); 3] = [(Icon::Share, "Share"), (Icon::Edit, "Rename"), (Icon::Delete, "Delete")];

struct ToolkitView {
    tabs: Tabs,
    /// Where the tabs' names are (the window's coordinates).
    tabs_at: Rect,
    /// Where the tabs' pages move.
    pages_at: Rect,
    chosen: Choices,
    /// The text fields ([`SEARCH`] to [`NOTE`]).
    fields: [TextField; 6],
    /// The finger that is selecting in a field or scrolling it, and which field.
    field_finger: Option<(u8, usize)>,
    /// How high the page was drawn last (smaller while the keyboard is up).
    page_h: i32,
    answered: String,
    acted: String,
    /// The finger on the number stepper, and where the stepper is (content coordinates).
    stepper: Stepper,
    stepper_at: Rect,
    /// The window (given once it is open: the menu button opens a menu through it).
    win: Rc<RefCell<Option<AppWindow>>>,
    /// What happened last (a button tapped, an item chosen, text sent), shown under the section it came from.
    said: [String; 3],
    /// What a finger is on now (lit while it stays there).
    pressed: Option<Target>,
    /// The two switches that work (the third row stays off and disabled, to show that look).
    switches: [bool; 2],
    /// The two check boxes that work.
    checks: [bool; 2],
    /// Whether the spinner turns.
    busy: bool,
    /// The photo picker was asked and has not answered yet; what came of the last pick or share.
    picking: bool,
    files_said: String,
    /// The list, the row swiped open, the rows chosen, the row being dragged and by which finger.
    rows: Vec<&'static str>,
    swiped: SwipeRow,
    selection: Selection,
    reorder: Reorder,
    reorder_finger: Option<u8>,
    row_h: i32,
    list_said: String,
    cell: Option<usize>,
    /// The sideways strip: how far it is scrolled, the finger in it and which way that finger goes, the chip chosen.
    strip: HScroll,
    strip_finger: Option<u8>,
    /// What the Controls tab's slider is set to, and the finger setting it.
    level: u8,
    slider_finger: Option<u8>,
    axis: DragAxis,
    chip: usize,
    /// The picture: how it is zoomed, the fingers on it, whether it was given to the window yet.
    zoom: Zoom,
    zoom_fingers: Vec<u8>,
    uploaded: bool,
    /// Where each thing was drawn last, in the content's own coordinates (as `Scroll` gives taps).
    hits: Vec<(Rect, Target)>,
    /// The scrolling page: where it is, and for each tab how far it is scrolled and how high its content is (from the last drawing).
    page: Rect,
    scrolls: [Scroll; 4],
    ends: [i32; 4],
}

impl ToolkitView {
    /// What is at (x, y) of the content (as `Scroll` gives touches: from the page's left edge and the content's top).
    fn hit(&self, x: i32, y: i32) -> Option<Target> {
        self.hits.iter().find(|(r, _)| r.contains(x + self.page.x, y)).map(|&(_, t)| t)
    }

    /// What is at (x, y) of the window.
    fn hit_on_screen(&self, x: i32, y: i32) -> Option<Target> {
        if !self.page.contains(x, y) {
            return None;
        }
        self.hit(x - self.page.x, y - self.page.y + self.scroll().offset())
    }

    fn scroll(&self) -> &Scroll {
        &self.scrolls[self.tabs.index]
    }

    /// A place of the page (x the window's, y the content's) on the screen (the window's coordinates).
    fn on_screen(&self, r: Rect) -> Rect {
        Rect::new(r.x, r.y + self.page.y - self.scroll().offset(), r.w, r.h)
    }

    /// Where `what` is on the screen (nowhere, if this tab has it not).
    fn place(&self, what: Target) -> Rect {
        self.hits.iter().find(|(_, t)| *t == what).map_or(Rect::default(), |&(r, _)| self.on_screen(r))
    }

    /// One step of the number (-1, 0 or 1), kept from 0 to 99.
    fn step(&mut self, by: i32) {
        self.chosen.count = self.chosen.count.saturating_add_signed(by).min(99);
    }

    fn with_window(&self, f: impl FnOnce(&AppWindow)) {
        if let Some(w) = self.win.borrow().as_ref() {
            f(w);
        }
    }

    /// Another tab shows: what was going on in the old one ends.
    fn changed_tab(&mut self) {
        for f in &mut self.fields {
            f.tap(Rect::default(), 0, 0);
        }
        self.pressed = None;
        self.selection.clear();
        self.swiped = SwipeRow::default();
        self.reorder.cancel();
        self.hits.clear();
        self.page_h = 0;
    }

    /// Give the window the picture the Lists tab zooms.
    fn upload(&mut self) {
        let (w, h) = PICTURE_SIZE;
        // (rings on a blend of two colours: something to see grow)
        let px: Vec<u32> = (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                let d = ((x - w / 2) * (x - w / 2) + (y - h / 2) * (y - h / 2)).isqrt();
                let ring = if d % 20 < 3 { 90 } else { 0 };
                let (r, g, b) = (40 + x * 160 / w, 60 + y * 120 / h, 150 - x * 90 / w);
                (((r + ring).min(255) << 16) | ((g + ring).min(255) << 8) | (b + ring).min(255)) as u32
            })
            .collect();
        let Some(window) = self.win.borrow().as_ref().and_then(|w| w.window()) else { return };
        if let Some(windows) = metallium_window::os::connect() {
            self.uploaded = windows.upload_image(window, PICTURE, w, h, &px).is_ok();
        }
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

/// What each tab shows.
impl ToolkitView {
    /// The Controls tab, its content's top at `top` on the screen; returns how high it came out.
    fn controls(&self, f: &mut Frame, top: i32, full: bool, hits: &mut Vec<(Rect, Target)>) -> i32 {
        let page = self.page;
        let (x, w, m) = (page.x, page.w, f.margin());
        let gap = m / 2;
        let pressed = self.pressed;
        // (the page's places are kept in the content's coordinates, with x the window's: drawn at `top` down)
        let at = |r: Rect| Rect::new(r.x, top + r.y, r.w, r.h);
        let mut y = 0;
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
        y = said(f, x, top, y, &self.said[1]) + m * 2;

        // Full screen
        y = heading(f, x, top, y, "Full screen", m);
        let r = Rect::new(x, y, w, 110);
        f.button(at(r), if full { Tone::Accent } else { Tone::Control }, if full { "Leave full screen" } else { "Go full screen" }, pressed == Some(Target::Fullscreen));
        hits.push((r, Target::Fullscreen));
        y += r.h;
        f.text(x, top + y + 12, FaceId::Caption, Ink::Dim, "AppWindow::set_fullscreen: the bars hide; swipe in from an edge");
        y += 12 + line_h(FaceId::Caption) + m * 2;

        // Files
        y = heading(f, x, top, y, "Files", m);
        let half = (w - m) / 2;
        let (r1, r2) = (Rect::new(x, y, half, 110), Rect::new(x + half + m, y, w - half - m, 110));
        f.button(at(r1), Tone::Control, "Pick a photo", pressed == Some(Target::Pick));
        f.button(at(r2), Tone::Control, "Share a note", pressed == Some(Target::Share));
        hits.push((r1, Target::Pick));
        hits.push((r2, Target::Share));
        y += 110;
        y = said(f, x, top, y, &self.files_said) + m * 2;

        // Menu
        y = heading(f, x, top, y, "Menu", m);
        let r = Rect::new(x, y, w, 110);
        f.button(at(r), Tone::Control, "Open a menu", pressed == Some(Target::MenuButton));
        hits.push((r, Target::MenuButton));
        y += r.h;
        f.text(x, top + y + 12, FaceId::Caption, Ink::Dim, "Or hold a finger on the card below");
        y += 12 + line_h(FaceId::Caption);
        y = said(f, x, top, y, &self.said[2]) + m * 2;

        // Sheet and notice
        y = heading(f, x, top, y, "Sheet and notice", m);
        let half = (w - gap) / 2;
        let (r1, r2) = (Rect::new(x, y, half, 110), Rect::new(x + half + gap, y, w - half - gap, 110));
        f.button(at(r1), Tone::Control, "Slide up a sheet", pressed == Some(Target::SheetButton));
        f.button(at(r2), Tone::Control, "Show a notice", pressed == Some(Target::NoticeButton));
        hits.push((r1, Target::SheetButton));
        hits.push((r2, Target::NoticeButton));
        y += 110 + m * 2;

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

        // Check boxes
        y = heading(f, x, top, y, "Checkboxes", m);
        for (i, name) in ["A checkbox", "Another"].iter().enumerate() {
            let r = Rect::new(x, y, w, 110);
            f.checkbox(at(r), name, self.checks[i], true, pressed == Some(Target::Check(i as u8)));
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
            f.radio(at(r), name, self.chosen.size == i as u8, true, pressed == Some(Target::Radio(i as u8)));
            hits.push((r, Target::Radio(i as u8)));
            y += r.h;
        }
        let r = Rect::new(x, y + gap, w, rh);
        f.dropdown(at(r), "Fruit", FRUITS[self.chosen.fruit], true, pressed == Some(Target::Drop));
        hits.push((r, Target::Drop));
        y = r.y + r.h;
        let r = Rect::new(x, y, w, rh);
        f.stepper(at(r), "Number", &format!("{}", self.chosen.count), self.stepper.held());
        hits.push((r, Target::Stepper));
        y += r.h + gap;
        let Choices { date: (yy, mm, dd), time, color, .. } = self.chosen;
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

        // Dialogs
        y = heading(f, x, top, y, "Dialog box", m);
        let half = (w - gap) / 2;
        for (i, name) in ["Ask something", "Tell something"].iter().enumerate() {
            let r = Rect::new(x + i as i32 * (half + gap), y, half, 110);
            f.button(at(r), Tone::Control, name, pressed == Some(Target::Ask(i as u8)));
            hits.push((r, Target::Ask(i as u8)));
        }
        y += 110;
        y = said(f, x, top, y, &self.answered) + m * 2;

        // Action icons
        y = heading(f, x, top, y, "Action icons", m);
        let iw = (w - 6 * gap / 2) / 7;
        for (i, (icon, _)) in ACTIONS.iter().enumerate() {
            let r = Rect::new(x + i as i32 * (iw + gap / 2), y, iw, iw);
            f.icon_button(at(r), *icon, pressed == Some(Target::Action(i as u8)));
            hits.push((r, Target::Action(i as u8)));
        }
        y += iw;
        y = said(f, x, top, y, &self.acted) + m * 2;

        // Spinner
        y = heading(f, x, top, y, "Working", m);
        let r = Rect::new(x, y, w - 140, 110);
        f.button(at(r), Tone::Control, if self.busy { "Stop" } else { "Start some work" }, pressed == Some(Target::Busy));
        hits.push((r, Target::Busy));
        if self.busy {
            f.spinner(at(Rect::new(x + w - 110, y, 110, 110)));
        }
        y += r.h;
        f.text(x, top + y + 12, FaceId::Caption, Ink::Dim, "Frame::spinner: work of unknown length");
        y += 12 + line_h(FaceId::Caption) + m * 2;

        y
    }

    /// The Text tab.
    fn text(&self, f: &mut Frame, top: i32, hits: &mut Vec<(Rect, Target)>) -> i32 {
        let page = self.page;
        let (x, w, m) = (page.x, page.w, f.margin());
        let gap = m / 2;
        let pressed = self.pressed;
        // (the page's places are kept in the content's coordinates, with x the window's: drawn at `top` down)
        let at = |r: Rect| Rect::new(r.x, top + r.y, r.w, r.h);
        let mut y = 0;
        y = heading(f, x, top, y, "Search box", m);
        let r = Rect::new(x, y, w, 120);
        f.search_box(at(r), &self.fields[SEARCH], "Search the fruit");
        let (_, field, clear) = ui::search_parts(r);
        hits.push((field, Target::Field(SEARCH)));
        if !self.fields[SEARCH].text().is_empty() {
            hits.push((clear, Target::ClearSearch));
        }
        y += r.h + gap;
        let query = self.fields[SEARCH].text();
        let found: Vec<&str> = FRUITS.iter().copied().filter(|n| ui::matches(query, n)).collect();
        if found.is_empty() {
            f.text(x, top + y, FaceId::Body, Ink::Dim, lang::tr("No results"));
            y += line_h(FaceId::Body) + 10;
        }
        for name in found {
            f.text(x, top + y, FaceId::Body, Ink::Secondary, name);
            y += line_h(FaceId::Body) + 10;
        }
        y += m * 2;

        y = heading(f, x, top, y, "Text fields", m);
        for (i, hint) in [(LINE, "Text: the keyboard offers words"), (PASSWORD, "Password"), (NUMBER, "Number: a number pad"), (EMAIL, "Email: the keyboard has @")] {
            let r = Rect::new(x, y, if i == PASSWORD { w - 200 - gap } else { w }, 130);
            f.text_field(at(r), &self.fields[i], hint);
            hits.push((r, Target::Field(i)));
            if i == PASSWORD {
                let b = Rect::new(x + w - 200, y, 200, 130);
                f.button(at(b), Tone::Control, if self.fields[i].is_revealed() { "Hide" } else { "Show" }, pressed == Some(Target::Reveal));
                hits.push((b, Target::Reveal));
            }
            y += r.h + gap;
        }
        y = said(f, x, top, y, &self.said[0]) + gap;
        for line in ["Hold a word to select it; drag to change what is selected.", "Hold a letter on the keyboard for its accents."] {
            f.text(x, top + y, FaceId::Caption, Ink::Dim, line);
            y += line_h(FaceId::Caption) + 6;
        }
        y += m * 2;

        y = heading(f, x, top, y, "Text of several lines", m);
        let r = Rect::new(x, y, w, 320);
        f.text_field(at(r), &self.fields[NOTE], "A note: Enter starts a new line");
        hits.push((r, Target::Field(NOTE)));
        y += r.h + gap;
        y += f.paragraph(x, top + y, w, FaceId::Body, Ink::Secondary, "Frame::paragraph wraps a long text between words onto as many lines as it needs, and says how high it came out.") + gap;
        f.text_fit(x, top + y, w, FaceId::Body, Ink::Dim, "Frame::text_fit keeps to one line and cuts what is too long for it, like this sentence here");
        y += line_h(FaceId::Body) + m * 2;
        y
    }

    /// The Lists tab.
    fn lists(&self, f: &mut Frame, top: i32, hits: &mut Vec<(Rect, Target)>) -> i32 {
        let page = self.page;
        let (x, w, m) = (page.x, page.w, f.margin());
        let gap = m / 2;
        let pressed = self.pressed;
        // (the page's places are kept in the content's coordinates, with x the window's: drawn at `top` down)
        let at = |r: Rect| Rect::new(r.x, top + r.y, r.w, r.h);
        let mut y = 0;
        let now = ticks();
        y = heading(f, x, top, y, "Swipe, choose, reorder", m);
        for line in ["Swipe a row left for its actions. Hold one to choose several.", "Drag the handle at its right to move it."] {
            f.text(x, top + y, FaceId::Caption, Ink::Dim, line);
            y += line_h(FaceId::Caption) + 6;
        }
        let rh = f.row_height();
        let n = self.rows.len();
        let held = self.reorder.held();
        // (the row held is drawn last: it lies over those it passes)
        for i in (0..n).filter(|&i| Some(i) != held).chain(held) {
            let r = Rect::new(x, y + i as i32 * rh, w, rh);
            hits.push((r, Target::Row(i)));
            let r = Rect::new(r.x, r.y + self.reorder.offset(i, rh, n), r.w, r.h);
            if self.selection.is_active() {
                f.checkbox(at(r), self.rows[i], self.selection.contains(i), true, pressed == Some(Target::Row(i)));
                continue;
            }
            let shift = self.swiped.offset(i, rh, ROW_ACTIONS.len(), now);
            let _ = f.list().push_clip(at(r));
            f.row(at(Rect::new(r.x - shift, r.y, r.w, r.h)), self.rows[i], "", "", false, pressed == Some(Target::Row(i)));
            f.drag_handle(at(Rect::new(r.x - shift, r.y, r.w, r.h)), held == Some(i));
            let lit = match pressed {
                Some(Target::RowAction(row, a)) if row == i => Some(a),
                _ => None,
            };
            f.row_actions(at(r), &ROW_ACTIONS, shift, lit);
            let _ = f.list().pop_clip();
        }
        y += n as i32 * rh;
        if self.selection.is_active() {
            let half = (w - gap) / 2;
            let (r1, r2) = (Rect::new(x, y + gap, half, 110), Rect::new(x + half + gap, y + gap, w - half - gap, 110));
            f.button(at(r1), Tone::Control, &format!("Delete {}", self.selection.items().len()), pressed == Some(Target::SelectionDelete));
            f.button(at(r2), Tone::Control, lang::tr("Done"), pressed == Some(Target::SelectionDone));
            hits.push((r1, Target::SelectionDelete));
            hits.push((r2, Target::SelectionDone));
            y += 110 + gap;
        }
        y = said(f, x, top, y, &self.list_said) + m * 2;

        y = heading(f, x, top, y, "Grid", m);
        let g = Grid::new(x, y, w, 3, gap, 0);
        for i in 0..6 {
            let r = g.cell(i);
            f.tile(at(r), if self.cell == Some(i) { Tone::Accent } else { Tone::Card }, pressed == Some(Target::Cell(i)));
            let (tw, th) = ui::measure(FaceId::Large, "0");
            f.text(r.x + (r.w - tw) / 2, top + r.y + (r.h - th) / 2, FaceId::Large, Ink::Primary, &format!("{}", i + 1));
            hits.push((r, Target::Cell(i)));
        }
        y += g.height(6) + m * 2;

        y = heading(f, x, top, y, "Sideways strip", m);
        let r = Rect::new(x, y, w, 110);
        hits.push((r, Target::Strip));
        let (cw, cg) = (CHIP_W, CHIP_GAP);
        let content = CHIPS.len() as i32 * (cw + cg) - cg;
        let mut strip = self.strip;
        f.strip(at(r), &mut strip, content, |f, left| {
            for (i, name) in CHIPS.iter().enumerate() {
                let c = Rect::new(left + i as i32 * (cw + cg), top + r.y, cw, r.h);
                f.button(c, if self.chip == i { Tone::Accent } else { Tone::Control }, name, false);
            }
        });
        y += r.h + m * 2;

        y = heading(f, x, top, y, "A picture to pinch", m);
        let r = Rect::new(x, y, w, w * 2 / 3);
        hits.push((r, Target::Picture));
        if self.uploaded {
            f.zoomed_picture(at(r), ImageId(PICTURE), PICTURE_SIZE, &self.zoom);
        } else {
            f.card(at(r));
        }
        y += r.h;
        f.text(x, top + y + 12, FaceId::Caption, Ink::Dim, "Two fingers zoom, one moves it; two taps zoom in and out");
        y += 12 + line_h(FaceId::Caption) + m * 2;
        y
    }

    /// The Look tab.
    fn look(&self, f: &mut Frame, top: i32, hits: &mut Vec<(Rect, Target)>) -> i32 {
        let page = self.page;
        let (x, w, m) = (page.x, page.w, f.margin());
        let gap = m / 2;
        // (the page's places are kept in the content's coordinates, with x the window's: drawn at `top` down)
        let at = |r: Rect| Rect::new(r.x, top + r.y, r.w, r.h);
        let mut y = 0;
        let th = *f.theme();
        // Settings rows
        y = heading(f, x, top, y, "Rows, switch, slider", m);
        let rh = f.row_height();
        f.row(at(Rect::new(x, y, w, rh)), "A row", "That opens a page", "", true, false);
        y += rh;
        f.row(at(Rect::new(x, y, w, rh)), "A value", "With a summary", "42 %", false, false);
        y += rh;
        for (i, name) in ["A switch", "Another"].iter().enumerate() {
            let r = Rect::new(x, y, w, rh);
            let on = self.switches[i];
            f.switch_row(at(r), name, if on { "On: tap to turn it off" } else { "Off: tap to turn it on" }, on, true, self.pressed == Some(Target::Switch(i as u8)));
            hits.push((r, Target::Switch(i as u8)));
            y += rh;
        }
        f.switch_row(at(Rect::new(x, y, w, rh)), "Disabled", "Off, and cannot be used now", false, false, false);
        y += rh + m / 2;
        y += f.section(x, top + y, "A SECTION HEADING") + m / 2;
        let r = Rect::new(x, y, w, rh / 2);
        f.slider(at(r), self.level);
        hits.push((r, Target::Slider));
        y += rh / 2 + m * 2;

        let bw = (w - 2 * gap) / 3;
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
        for line in ["Äpfel, café, señor, ça va? €5", "😀 😂 😍 👍 🎉 🔥 ☀ 🍕"] {
            f.text(x, top + y, FaceId::Title, Ink::Primary, line);
            y += line_h(FaceId::Title) + 14;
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
        for line in ["A flat black page. Magic, the moving wallpaper, shows", "through headings, tiles, sliders and what is on.", "The user changes it in Settings."] {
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
        let on = |flag: u8| String::from(if th.flags & flag != 0 { "On" } else { "Off" });
        for (name, v) in [("Language", String::from(Lang::from_u8(th.lang).name())), ("Larger text", on(Theme::LARGE_TEXT)), ("High contrast", on(Theme::HIGH_CONTRAST))] {
            f.text(x, top + y, FaceId::Body, Ink::Secondary, name);
            f.text_right(x + w, top + y, FaceId::Body, Ink::Secondary, &v);
            y += line_h(FaceId::Body) + 14;
        }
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
        f.text(x, top + y, FaceId::Caption, Ink::Dim, "Tabs: tap a name, or drag the names or the page");
        y += line_h(FaceId::Caption) + m;
        y
    }

    /// A tap at (cx, cy) of the content, which is (x, y) of the window.
    fn tapped(&mut self, cx: i32, cy: i32, x: i32, y: i32) {
        let what = self.hit(cx, cy);
        // (a tap on a field starts typing there; anywhere else it stops)
        if !matches!(what, Some(Target::Reveal | Target::ClearSearch)) {
            for i in 0..self.fields.len() {
                let r = self.place(Target::Field(i));
                self.fields[i].tap(r, x, y);
            }
        }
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
        if let Some((tag, pick)) = pick {
            self.with_window(|w| w.pick(tag, pick));
        }
        match what {
            Some(Target::ClearSearch) => self.fields[SEARCH].clear(),
            Some(Target::Reveal) => {
                let on = !self.fields[PASSWORD].is_revealed();
                self.fields[PASSWORD].reveal(on);
            }
            Some(Target::Ask(i)) => self.with_window(|w| match i {
                0 => w.dialog(ASK_DELETE, Dialog::new("Delete the note?", "What is written on the Text tab's note is removed. It cannot be brought back.").ok("Delete").cancel("Keep")),
                _ => w.dialog(TELL, Dialog::new("Saved", "A message only tells something, and has one button.").notice()),
            }),
            Some(Target::SheetButton) => self.with_window(|w| w.sheet(SHEET, SHEET_ITEMS.iter().fold(Sheet::new("A sheet"), |s, &(icon, name)| s.icon_item(icon, name)))),
            Some(Target::NoticeButton) => self.with_window(|w| w.notice("Saved. A notice goes by itself.")),
            Some(Target::Busy) => self.busy = !self.busy,
            Some(Target::Action(i)) => self.acted = format!("Tapped: {}", ACTIONS[i as usize].1),
            Some(Target::Radio(i)) => self.chosen.size = i,
            Some(Target::Button(i)) => self.said[1] = format!("Tapped: {}", BUTTONS[i as usize].0),
            Some(Target::Switch(i)) => self.switches[i as usize] = !self.switches[i as usize],
            Some(Target::Check(i)) => self.checks[i as usize] = !self.checks[i as usize],
            Some(Target::Fullscreen) => self.with_window(|w| w.set_fullscreen(!w.is_fullscreen())),
            Some(Target::Pick) => {
                self.picking = metallium_programs::picker::pick_photo();
                if !self.picking {
                    self.files_said = String::from("The picker did not start");
                }
            }
            Some(Target::Share) => {
                let typed = self.fields[NOTE].text().trim();
                let text = if typed.is_empty() { "A note from Toolkit" } else { typed };
                let ok = metallium_programs::fs::write("/data/note.txt", text.as_bytes()).is_ok() && metallium_programs::picker::share("note.txt");
                self.files_said = String::from(if ok { "Sharing note.txt" } else { "Could not share" });
            }
            Some(Target::MenuButton) => {
                let r = self.place(Target::MenuButton);
                self.with_window(|w| w.show_menu((r.x + r.w / 2, r.y + r.h / 2), Menu::new(MENU_BUTTON).item("First item").item("Second item").item_if("Not now (disabled)", false)));
            }
            Some(Target::Row(i)) => {
                if self.selection.is_active() {
                    self.selection.toggle(i);
                    return;
                }
                let r = self.hits.iter().find(|(_, t)| *t == Target::Row(i)).map_or(Rect::default(), |h| h.0);
                if self.swiped.opened() == Some(i) {
                    match ui::action_at(r, ROW_ACTIONS.len(), cx + self.page.x, cy) {
                        Some(0) => self.list_said = format!("Share: {}", self.rows[i]),
                        Some(_) => self.list_said = format!("Deleted: {}", self.rows.remove(i)),
                        None => {}
                    }
                    self.swiped = SwipeRow::default();
                } else if self.swiped.opened().is_some() {
                    self.swiped.close(ticks());
                } else {
                    self.list_said = format!("Opened: {}", self.rows[i]);
                }
            }
            Some(Target::SelectionDone) => self.selection.clear(),
            Some(Target::SelectionDelete) => {
                // (from the end: the places before stay what they were)
                for &i in self.selection.items().iter().rev() {
                    if i < self.rows.len() {
                        self.rows.remove(i);
                    }
                }
                self.list_said = format!("Deleted {}", self.selection.items().len());
                self.selection.clear();
                if self.rows.is_empty() {
                    self.rows = ROWS.to_vec();
                }
            }
            Some(Target::Cell(i)) => self.cell = Some(i),
            _ => {}
        }
        if self.rows.is_empty() {
            self.rows = ROWS.to_vec();
        }
    }
}

impl View for ToolkitView {
    /// A quick swipe on a row of the list opens its actions, or shuts them. (The tabs' pages follow the finger by themselves: `Tabs::pointer`.)
    fn swipe(&mut self, dir: app::Swipe, x: i32, y: i32) -> bool {
        let Some(Target::Row(i)) = self.hit_on_screen(x, y) else { return false };
        if self.selection.is_active() {
            return false;
        }
        if dir == app::Swipe::Left {
            self.swiped.open(i, ticks());
        } else if self.swiped.opened().is_some() {
            self.swiped.close(ticks());
        } else {
            return false;
        }
        true
    }

    fn draw(&mut self, f: &mut Frame) {
        let c = f.content();
        let top = f.title("Toolkit");
        self.tabs_at = Rect::new(c.x, top, c.w, 100);
        f.tabs(self.tabs_at, &TABS, &self.tabs);
        let top = top + self.tabs_at.h + f.margin() / 2;
        // the page, down to the bottom of the safe part (above the keyboard while it shows)
        let safe = f.safe();
        self.page = Rect::new(c.x, top, c.w, (safe.y + safe.h - top).max(0));
        let page = self.page;
        let tab = self.tabs.index;
        // (a stepper held down steps again and again)
        let step = self.stepper.tick(ticks());
        self.step(step);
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
        let full = self.win.borrow().as_ref().is_some_and(|w| w.is_fullscreen());
        let mut scrolls = self.scrolls;
        let ends_was = self.ends.map(|e| e.max(1));
        // (the keyboard came up for a field low on the page: it is scrolled into sight)
        if page.h != self.page_h {
            self.page_h = page.h;
            let typing = self.fields.iter().position(|f| f.wants_keyboard());
            if let Some(&(r, _)) = self.hits.iter().find(|(_, t)| typing.is_some_and(|i| *t == Target::Field(i))) {
                scrolls[tab].set_bounds(page.h, ends_was[tab]);
                scrolls[tab].reveal(r.y, r.h);
            }
        }
        // (the page's height is the last drawing's: it is drawn the same way each time)
        let mut hits = Vec::new();
        let mut ends = self.ends;
        let view = &*self;
        // the pages move over the whole width, under the tabs' names
        let pages = Rect::new(0, page.y, f.size().0, page.h);
        f.pivot(pages, &view.tabs, |f, shown| {
            // (only the chosen tab's places can be touched)
            let mut unused = Vec::new();
            let hits = if shown == tab { &mut hits } else { &mut unused };
            let mut end = 0;
            f.scrolled(page, &mut scrolls[shown], ends_was[shown], |f, top| {
                end = match shown {
                    CONTROLS => view.controls(f, top, full, hits),
                    TEXT => view.text(f, top, hits),
                    LISTS => view.lists(f, top, hits),
                    LOOK => view.look(f, top, hits),
                    _ => 0,
                };
            });
            ends[shown] = end;
        });
        self.scrolls = scrolls;
        self.pages_at = pages;
        self.stepper_at = hits.iter().find(|(_, t)| *t == Target::Stepper).map_or(self.stepper_at, |&(r, _)| r);
        self.hits = hits;
        self.row_h = self.hits.iter().find(|(_, t)| matches!(t, Target::Row(_))).map_or(self.row_h, |&(r, _)| r.h);
        // (the first drawing, or the page's height changed (a line about what happened came): drawn again at once with the right height)
        if self.ends != ends {
            self.ends = ends;
            self.with_window(|w| w.invalidate());
        }
    }

    fn animating(&self, now: u64) -> bool {
        self.scroll().moving(now)
            || self.tabs.animating(now)
            || self.stepper.held() != 0
            || (self.tabs.index == CONTROLS && self.busy)
            || (self.tabs.index == LISTS && (self.swiped.animating(now) || self.strip.moving(now)))
    }

    /// (a pull down refreshes only where no drag downwards means something else)
    fn can_refresh(&self) -> bool {
        self.tabs.index != LISTS
    }

    fn answered(&mut self, tag: u32, ok: bool) {
        match (tag, ok) {
            (ASK_DELETE, true) => {
                self.fields[NOTE].clear();
                self.answered = String::from("Deleted");
            }
            (ASK_DELETE, false) => self.answered = String::from("Kept"),
            _ => self.answered = String::from("Closed"),
        }
    }

    fn sheet_chosen(&mut self, _tag: u32, item: usize) {
        let name = SHEET_ITEMS.get(item).map_or("?", |i| i.1);
        self.with_window(|w| w.notice(&format!("{name}: chosen from the sheet")));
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
        let ended = matches!(phase, Phase::Up | Phase::Cancel);
        if phase == Phase::Down && !self.uploaded {
            // (before any page with it comes into sight)
            self.upload();
        }
        let down_on = if phase == Phase::Down { self.hit_on_screen(x, y) } else { None };
        // the tabs: every finger is theirs to look at; what moves sideways keeps its own (the toolkit knows where those were drawn)
        let touch = self.tabs.pointer(self.pages_at, id, phase, x, y, ticks());
        if touch != TabTouch::None {
            // (what else followed the finger lets go)
            self.scrolls[self.tabs.index].pointer(self.page, id, Phase::Cancel, x, y, ticks());
            self.stepper.cancel();
            self.pressed = None;
            self.field_finger = None;
            self.zoom_fingers.clear();
            if touch == TabTouch::Changed {
                self.changed_tab();
            }
            return true;
        }
        // the slider: sideways it is set, up and down the page scrolls
        if down_on == Some(Target::Slider) {
            self.slider_finger = Some(id);
            self.axis.down(x, y);
        }
        if self.slider_finger == Some(id) {
            let way = if phase == Phase::Move { self.axis.moved(x, y) } else { None };
            if ended || way == Some(Axis::Down) {
                self.slider_finger = None;
            }
            if way == Some(Axis::Across) || phase == Phase::Up {
                let r = self.place(Target::Slider);
                self.level = ui::slider_value(r, x);
                self.scrolls[self.tabs.index].pointer(self.page, id, Phase::Cancel, x, y, ticks());
                return true;
            }
        }
        // a field with something selected, or more lines than show: the drag is its own
        if let Some(Target::Field(i)) = down_on {
            if self.fields[i].takes_drags(self.place(Target::Field(i))) {
                self.field_finger = Some((id, i));
            }
        }
        if let Some((finger, i)) = self.field_finger {
            if finger == id {
                if ended {
                    self.field_finger = None;
                }
                let r = self.place(Target::Field(i));
                let changed = self.fields[i].pointer(r, id, phase, x, y);
                // (one field is typed in at a time)
                if phase == Phase::Up && self.fields[i].is_focused() {
                    for (j, f) in self.fields.iter_mut().enumerate() {
                        if j != i {
                            f.tap(Rect::default(), 0, 0);
                        }
                    }
                }
                return changed;
            }
        }
        // a row dragged by its handle
        if let Some(Target::Row(i)) = down_on {
            let r = self.place(Target::Row(i));
            if !self.selection.is_active() && self.swiped.opened().is_none() && ui::handle_rect(r).contains(x, y) {
                self.reorder.down(i, y);
                self.reorder_finger = Some(id);
                return true;
            }
        }
        if self.reorder_finger == Some(id) {
            self.reorder.moved(y);
            if ended {
                self.reorder_finger = None;
                if phase == Phase::Cancel {
                    self.reorder.cancel();
                } else if let Some((from, to)) = self.reorder.up(self.row_h, self.rows.len()) {
                    ui::reorder(&mut self.rows, from, to);
                    self.list_said = format!("Moved to place {}", to + 1);
                }
            }
            return true;
        }
        // the picture: two fingers zoom it, and zoomed, one moves it
        if down_on == Some(Target::Picture) {
            self.zoom_fingers.push(id);
        }
        if self.zoom_fingers.contains(&id) {
            let alone = self.zoom_fingers.len() < 2 && !self.zoom.zoomed();
            let r = self.place(Target::Picture);
            let changed = self.zoom.pointer(r, PICTURE_SIZE, id, phase, x, y, ticks());
            if ended {
                self.zoom_fingers.retain(|&f| f != id);
            }
            if !alone {
                self.scrolls[self.tabs.index].pointer(self.page, id, Phase::Cancel, x, y, ticks());
                return changed;
            }
        }
        // the strip: the finger goes sideways (the strip's) or up and down (the page's)
        if down_on == Some(Target::Strip) {
            self.strip_finger = Some(id);
            self.axis.down(x, y);
        }
        let mut changed = false;
        if self.strip_finger == Some(id) {
            let r = self.place(Target::Strip);
            let way = if phase == Phase::Move { self.axis.moved(x, y) } else { None };
            let touch = self.strip.pointer(r, id, if way == Some(Axis::Down) { Phase::Cancel } else { phase }, x, y, ticks());
            if way == Some(Axis::Down) || ended {
                self.strip_finger = None;
            }
            match touch {
                Touch::Tap(cx, _) => {
                    let i = (cx / (CHIP_W + CHIP_GAP)).max(0) as usize;
                    self.chip = i.min(CHIPS.len() - 1);
                    changed = true;
                }
                Touch::Scrolling => {
                    self.scrolls[self.tabs.index].pointer(self.page, id, Phase::Cancel, x, y, ticks());
                    return true;
                }
                _ => {}
            }
        }
        let tab = self.tabs.index;
        let page = self.page;
        changed
            | match self.scrolls[tab].pointer(page, id, phase, x, y, ticks()) {
                Touch::Down(cx, cy) => {
                    if self.hit(cx, cy) == Some(Target::Stepper) {
                        self.stepper.press(self.stepper_at, cx + page.x, cy, ticks());
                    }
                    self.pressed = match self.hit(cx, cy) {
                        // (a row swiped open: its buttons)
                        Some(Target::Row(i)) if self.swiped.opened() == Some(i) => {
                            let r = self.hits.iter().find(|(_, t)| *t == Target::Row(i)).map_or(Rect::default(), |h| h.0);
                            ui::action_at(r, ROW_ACTIONS.len(), cx + page.x, cy).map(|a| Target::RowAction(i, a))
                        }
                        what => what.filter(|t| !matches!(t, Target::Field(_) | Target::Card | Target::Strip | Target::Picture | Target::Slider)),
                    };
                    self.pressed.is_some()
                }
                Touch::Scrolling => {
                    self.pressed = None;
                    self.stepper.cancel();
                    true
                }
                Touch::Tap(cx, cy) => {
                    self.pressed = None;
                    self.tapped(cx, cy, x, y);
                    true
                }
                Touch::None => {
                    if ended {
                        self.stepper.cancel();
                    }
                    ended && self.pressed.take().is_some()
                }
            }
    }

    fn long_press(&mut self, x: i32, y: i32) -> bool {
        match self.hit_on_screen(x, y) {
            Some(Target::Row(i)) if !self.selection.is_active() && self.reorder.held().is_none() => {
                self.swiped = SwipeRow::default();
                self.selection.start(i);
                true
            }
            _ => false,
        }
    }

    fn key(&mut self, code: u32, down: bool, mods: u32) -> bool {
        // (keys go to the field typed in)
        let Some(i) = self.fields.iter().position(|f| f.is_focused()) else { return false };
        match self.fields[i].key(code, down, mods) {
            Edit::Ignored => false,
            Edit::Submit => {
                let t = String::from(self.fields[i].text().trim());
                if i != SEARCH {
                    self.said[0] = match t.len() {
                        0 => String::from("Enter with nothing typed"),
                        _ if i == PASSWORD => String::from("Enter: a password"),
                        _ => format!("Enter: \"{t}\""),
                    };
                    self.fields[i].clear();
                }
                true
            }
            Edit::Changed | Edit::Done => true,
        }
    }

    fn context_menu(&mut self, x: i32, y: i32) -> Option<Menu> {
        match self.hit_on_screen(x, y) {
            Some(Target::Field(i)) => {
                // (the word held is selected, and the menu is for it)
                let r = self.place(Target::Field(i));
                self.field_finger = None;
                self.fields[i].select_at(r, x, y).then(|| app::field_menu(MENU_FIELD + i as u32, &self.fields[i]))
            }
            Some(Target::Card) => Some(Menu::new(MENU_CARD).item("Pin").item("Share").item("Delete")),
            _ => None,
        }
    }

    fn menu_chosen(&mut self, tag: u32, item: usize) -> bool {
        if tag >= MENU_FIELD {
            return app::field_menu_chosen(&mut self.fields[(tag - MENU_FIELD) as usize], item);
        }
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
            tabs: Tabs::new(TABS.len()),
            tabs_at: Rect::default(),
            pages_at: Rect::default(),
            chosen: Choices::new(),
            fields: [TextField::with_max(40), TextField::with_max(80), TextField::password(40), TextField::number(12), TextField::email(60), TextField::multiline(400)],
            field_finger: None,
            page_h: 0,
            answered: String::new(),
            acted: String::new(),
            stepper: Stepper::default(),
            stepper_at: Rect::default(),
            said: [String::new(), String::new(), String::new()],
            pressed: None,
            switches: [true, false],
            checks: [true, false],
            busy: false,
            picking: false,
            files_said: String::new(),
            rows: ROWS.to_vec(),
            swiped: SwipeRow::default(),
            selection: Selection::default(),
            reorder: Reorder::default(),
            reorder_finger: None,
            row_h: 1,
            list_said: String::new(),
            cell: None,
            strip: HScroll::default(),
            strip_finger: None,
            level: 60,
            slider_finger: None,
            axis: DragAxis::default(),
            chip: 0,
            zoom: Zoom::default(),
            zoom_fingers: Vec::new(),
            uploaded: false,
            hits: Vec::new(),
            page: Rect::default(),
            scrolls: [Scroll::new(); 4],
            ends: [0; 4],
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
