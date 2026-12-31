#![no_std]
#![no_main]
// Notes: short notes the user types, newest first, kept in the app's own storage. The sample for typing (`ui::TextField`: the system's keyboard comes up while the field
// at the top is typed in, Enter adds the note) and for a context menu on a list (a long press on a note: Delete).
extern crate alloc;
use alloc::rc::Rc;
use alloc::string::String;
use core::cell::RefCell;
use alloc::vec::Vec;
use metallium_draw::{FaceId, Rect};
use metallium_programs::app::*;
use metallium_programs::tile;
use metallium_programs::*;
use metallium_window::os::app::{self, AppWindow, View};
use metallium_window::proto::Phase;
use metallium_window::ui::{self, Edit, Frame, Ink, Menu, Scroll, TextField, Touch};

/// The blob the notes are kept in (one per line, newest first), and how many are kept.
const FILE: &str = "notes.txt";
const MAX_NOTES: usize = 50;
/// The menu tag of the note field's menu (Copy, Paste, Clear); the notes' own are their indexes.
const FIELD_TAG: u32 = 10_000;

struct NotesView {
    /// Notes shared to this app (a `share` intent: the text of a file the manager copied in), added at the next draw.
    incoming: Rc<RefCell<Vec<String>>>,
    storage: Storage,
    field: TextField,
    notes: Vec<String>,
    /// Where the field was drawn last, and each note (in the list's content: as `Scroll` gives touches), to find what a finger is on.
    field_at: Rect,
    rows: Vec<(Rect, usize)>,
    /// The list under the field: where it is, and how far it is scrolled.
    list_at: Rect,
    scroll: Scroll,
}

impl NotesView {
    fn save(&self) {
        let mut s = String::new();
        for n in &self.notes {
            s.push_str(n);
            s.push('\n');
        }
        let _ = self.storage.save(FILE, s.as_bytes());
        show_on_tile(&self.notes);
    }

    fn add(&mut self) {
        let t = String::from(self.field.text().trim());
        if t.is_empty() {
            return;
        }
        self.notes.insert(0, t);
        self.notes.truncate(MAX_NOTES);
        self.field.clear();
        self.save();
    }
}

/// The newest notes on the app's tile.
fn show_on_tile(notes: &[String]) {
    let lines = notes.iter().take(tile::LINES_MAX).cloned().collect();
    tile::set(&tile::Content { count: 0, lines });
}

/// A note's card, its text (a long note shows its start).
fn draw_note(f: &mut Frame, r: Rect, n: &str, m: i32) {
    f.card(r);
    let mut shown = String::new();
    for ch in n.chars() {
        shown.push(ch);
        if ui::measure(FaceId::Body, &shown).0 > r.w - 2 * m - 40 {
            shown.pop();
            shown.push_str("...");
            break;
        }
    }
    let (_, th) = ui::measure(FaceId::Body, "Ag");
    f.text(r.x + m, r.y + (r.h - th) / 2, FaceId::Body, Ink::Primary, &shown);
}

fn load_notes(storage: &Storage) -> Vec<String> {
    match storage.load(FILE) {
        Ok(Some(b)) => String::from_utf8_lossy(&b).lines().filter(|l| !l.is_empty()).map(String::from).collect(),
        _ => Vec::new(),
    }
}

impl View for NotesView {
    fn refresh(&mut self) {
        self.notes = load_notes(&self.storage);
    }

    fn draw(&mut self, f: &mut Frame) {
        let shared: Vec<String> = self.incoming.borrow_mut().drain(..).collect();
        if !shared.is_empty() {
            for n in shared {
                self.notes.insert(0, n);
            }
            self.notes.truncate(MAX_NOTES);
            self.save();
        }
        let c = f.content();
        let top = f.title("Notes");
        let m = f.margin();
        let fh = 130;
        self.field_at = Rect::new(c.x, top, c.w, fh);
        let field = self.field.clone();
        f.text_field(self.field_at, &field, "Write a note");
        // the notes, newest first, in a list that scrolls, down to the bottom of the safe part (it is above the keyboard while it shows)
        self.rows.clear();
        self.list_at = Rect::default();
        let y0 = top + fh + m;
        if self.notes.is_empty() {
            f.text(c.x, y0, FaceId::Body, Ink::Dim, "No notes yet");
            return;
        }
        let rh = 110;
        let step = rh + m / 2;
        // (down to the safe part's very bottom: the cards slide out under its edge as they scroll)
        let safe = f.safe();
        self.list_at = Rect::new(c.x, y0, c.w, (safe.y + safe.h - y0).max(0));
        let list_at = self.list_at;
        let notes = core::mem::take(&mut self.notes);
        let mut rows = core::mem::take(&mut self.rows);
        let mut scroll = self.scroll;
        f.scrolled(list_at, &mut scroll, notes.len() as i32 * step - m / 2 + m, |f, top| {
            let vis = f.visible();
            for (i, n) in notes.iter().enumerate() {
                let y = top + i as i32 * step;
                if y + rh < vis.y || y > vis.bottom() {
                    continue;
                }
                draw_note(f, Rect::new(list_at.x, y, list_at.w, rh), n, m);
                rows.push((Rect::new(0, i as i32 * step, list_at.w, rh), i));
            }
        });
        self.scroll = scroll;
        self.rows = rows;
        self.notes = notes;
    }

    fn animating(&self, now: u64) -> bool {
        self.scroll.moving(now)
    }

    fn pointer(&mut self, id: u8, phase: Phase, x: i32, y: i32) -> bool {
        // the list: scrolls (a tap there stops typing)
        match self.scroll.pointer(self.list_at, id, phase, x, y, ticks()) {
            Touch::Scrolling => return true,
            Touch::Tap(..) => return self.field.tap(self.field_at, x, y),
            Touch::Down(..) => return false,
            Touch::None => {}
        }
        // (a tap: on the field typing starts, anywhere else it stops)
        if phase == Phase::Up {
            return self.field.tap(self.field_at, x, y);
        }
        false
    }

    fn key(&mut self, code: u32, down: bool, mods: u32) -> bool {
        match self.field.key(code, down, mods) {
            Edit::Ignored => false,
            Edit::Submit => {
                self.add();
                true
            }
            Edit::Changed | Edit::Done => true,
        }
    }

    fn context_menu(&mut self, x: i32, y: i32) -> Option<Menu> {
        if self.field_at.contains(x, y) {
            return Some(app::field_menu(FIELD_TAG, &self.field));
        }
        // (only the part of the list that shows: a card's part under its edge cannot be pressed)
        if !self.list_at.contains(x, y) {
            return None;
        }
        let (cx, cy) = (x - self.list_at.x, y - self.list_at.y + self.scroll.offset());
        let &(_, i) = self.rows.iter().find(|(r, _)| r.contains(cx, cy))?;
        Some(Menu::new(i as u32).item("Delete"))
    }

    fn menu_chosen(&mut self, tag: u32, item: usize) -> bool {
        if tag == FIELD_TAG {
            return app::field_menu_chosen(&mut self.field, item);
        }
        if (tag as usize) < self.notes.len() {
            self.notes.remove(tag as usize);
            self.save();
        }
        true
    }
}

#[derive(Default)]
struct Notepad {
    win: Option<AppWindow>,
    incoming: Rc<RefCell<Vec<String>>>,
}

impl UIAbility for Notepad {
    fn on_create(&mut self, ctx: &AppContext) {
        let storage = ctx.storage();
        let notes = load_notes(&storage);
        println!("[notepad] started ({} notes)", notes.len());
        show_on_tile(&notes);
        self.win = Some(app::open(ctx, "Notes", NotesView { incoming: self.incoming.clone(), storage, field: TextField::with_max(200), notes, field_at: Rect::default(), rows: Vec::new(), list_at: Rect::default(), scroll: Scroll::new() }));
    }
    fn on_foreground(&mut self, _ctx: &AppContext) {
        println!("[notepad] in front");
    }
    /// A file shared to Notes (`handles = share main`): its text becomes a note; the copy is removed.
    fn on_intent(&mut self, _ctx: &AppContext, intent: &metallium_programs::intents::Intent) {
        if intent.action != "share" || intent.data.contains('/') {
            return;
        }
        let path = alloc::format!("/data/{}", intent.data);
        let text = metallium_programs::fs::read(&path).map(|b| String::from(String::from_utf8_lossy(&b[..b.len().min(200)]).trim())).unwrap_or_default();
        let _ = metallium_programs::fs::remove_file(&path);
        println!("[notepad] a note shared from {}", intent.from);
        if !text.is_empty() {
            self.incoming.borrow_mut().push(text);
            if let Some(w) = &self.win {
                w.invalidate();
            }
        }
    }
}

metallium_app!(Notepad);
