#![no_std]
#![no_main]
// Notes: short notes the user types, newest first, kept in the app's own storage. The sample for typing (`ui::TextField`: the system's keyboard comes up while the field
// at the top is typed in, Enter adds the note) and for a context menu on a list (a long press on a note: Delete).
extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use metallium_draw::{FaceId, Rect};
use metallium_programs::app::*;
use metallium_programs::*;
use metallium_window::os::app::{self, AppWindow, View};
use metallium_window::proto::Phase;
use metallium_window::ui::{self, Edit, Frame, Ink, Menu, TextField};

/// The blob the notes are kept in (one per line, newest first), and how many are kept.
const FILE: &str = "notes.txt";
const MAX_NOTES: usize = 50;

struct NotesView {
    storage: Storage,
    field: TextField,
    notes: Vec<String>,
    /// Where the field and each note shown were drawn last (to find what a finger is on).
    field_at: Rect,
    rows: Vec<(Rect, usize)>,
}

impl NotesView {
    fn save(&self) {
        let mut s = String::new();
        for n in &self.notes {
            s.push_str(n);
            s.push('\n');
        }
        let _ = self.storage.save(FILE, s.as_bytes());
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

impl View for NotesView {
    fn draw(&mut self, f: &mut Frame) {
        let c = f.content();
        let top = f.title("Notes");
        let m = f.margin();
        let fh = 130;
        self.field_at = Rect::new(c.x, top, c.w, fh);
        let field = self.field.clone();
        f.text_field(self.field_at, &field, "Write a note");
        // the notes, newest first, as many as fit above the bottom of the safe part (it is above the keyboard while it shows)
        self.rows.clear();
        let mut y = top + fh + m;
        let bottom = c.y + c.h;
        if self.notes.is_empty() {
            f.text(c.x, y, FaceId::Title, Ink::Dim, "No notes yet");
            return;
        }
        let rh = 110;
        for (i, n) in self.notes.iter().enumerate() {
            if y + rh > bottom {
                break;
            }
            let r = Rect::new(c.x, y, c.w, rh);
            f.card(r);
            // (a long note shows its start)
            let mut shown = String::new();
            for ch in n.chars() {
                shown.push(ch);
                if ui::measure(FaceId::Large, &shown).0 > r.w - 2 * m - 40 {
                    shown.pop();
                    shown.push_str("...");
                    break;
                }
            }
            let (_, th) = ui::measure(FaceId::Large, "Ag");
            f.text(r.x + m, r.y + (rh - th) / 2, FaceId::Large, Ink::Primary, &shown);
            self.rows.push((r, i));
            y += rh + m / 2;
        }
    }

    fn pointer(&mut self, _id: u8, phase: Phase, x: i32, y: i32) -> bool {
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
        let &(_, i) = self.rows.iter().find(|(r, _)| r.contains(x, y))?;
        Some(Menu::new(i as u32).item("Delete"))
    }

    fn menu_chosen(&mut self, tag: u32, _item: usize) -> bool {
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
}

impl UIAbility for Notepad {
    fn on_create(&mut self, ctx: &AppContext) {
        let storage = ctx.storage();
        let notes: Vec<String> = match storage.load(FILE) {
            Ok(Some(b)) => String::from_utf8_lossy(&b).lines().filter(|l| !l.is_empty()).map(String::from).collect(),
            _ => Vec::new(),
        };
        println!("[notepad] started ({} notes)", notes.len());
        self.win = Some(app::open(ctx, "Notes", NotesView { storage, field: TextField::with_max(200), notes, field_at: Rect::default(), rows: Vec::new() }));
    }
    fn on_foreground(&mut self, _ctx: &AppContext) {
        println!("[notepad] in front");
    }
}

metallium_app!(Notepad);
