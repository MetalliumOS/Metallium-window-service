#![no_std]
#![no_main]
// Contacts: the people the user keeps, in the system's contact list (`metallium_programs::shared::contacts`), which any app with the contacts permission can read.
// The list (a tap opens a person; a long press: copy the number, delete), the edit page (name, number, e-mail, with the clipboard in each field's long-press menu).
// The app asks for the permission itself, like any other app: the question comes over it the first time.
extern crate alloc;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use metallium_draw::{FaceId, Rect};
use metallium_programs::app::*;
use metallium_programs::permissions::{self, Answer, Permission};
use metallium_programs::shared::{clipboard, contacts, Contact};
use metallium_programs::*;
use metallium_window::os::app::{self, AppWindow, View};
use metallium_window::proto::Phase;
use metallium_window::ui::{self, Edit, Frame, Ink, Menu, Scroll, TextField, Tone, Touch};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Perm {
    Asking,
    Refused,
    Ready,
}

struct Gate {
    perm: Perm,
    list: Vec<Contact>,
    /// What went wrong with the last save or delete (shown on the page).
    note: String,
}

fn inside(r: Rect, x: i32, y: i32) -> bool {
    r.w > 0 && x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    List,
    Edit,
}

/// The menu tags: a list row is its index, a field of the edit page is `FIELD + n`.
const FIELD: u32 = 10_000;

struct ContactsView {
    gate: Rc<RefCell<Gate>>,
    page: Page,
    edit_id: u32,
    fields: [TextField; 3],
    field_at: [Rect; 3],
    /// The buttons: New (list); Save, Cancel, Delete (edit page).
    keys: [Rect; 3],
    pressed: Option<usize>,
    rows: Vec<(Rect, usize)>,
    pressed_row: Option<usize>,
    list_at: Rect,
    scroll: Scroll,
}

impl ContactsView {
    fn reload(&mut self) {
        let mut g = self.gate.borrow_mut();
        match contacts::list() {
            Ok(l) => g.list = l,
            Err(e) => g.note = alloc::format!("Could not read the contacts ({e:?})"),
        }
    }

    fn open(&mut self, c: Option<&Contact>) {
        self.page = Page::Edit;
        self.edit_id = c.map_or(0, |c| c.id);
        self.fields[0].set_text(c.map_or("", |c| &c.name));
        self.fields[1].set_text(c.map_or("", |c| &c.phone));
        self.fields[2].set_text(c.map_or("", |c| &c.email));
        for f in &mut self.fields {
            f.blur();
        }
        self.gate.borrow_mut().note.clear();
    }

    fn save(&mut self) {
        let c = Contact { id: self.edit_id, name: self.fields[0].text().trim().into(), phone: self.fields[1].text().trim().into(), email: self.fields[2].text().trim().into() };
        match contacts::save(&c) {
            Ok(id) => {
                println!("[contacts] saved {id}");
                self.page = Page::List;
                self.reload();
                self.gate.borrow_mut().note.clear();
            }
            Err(e) => {
                println!("[contacts] save failed: {e:?}");
                self.gate.borrow_mut().note = String::from(match e {
                    metallium_programs::shared::Error::Invalid => "A name is needed (and a line break cannot be kept)",
                    _ => "Could not save the contact",
                });
            }
        }
    }

    fn delete(&mut self, id: u32) {
        match contacts::delete(id) {
            Ok(()) => {
                println!("[contacts] deleted {id}");
                self.reload();
            }
            Err(e) => self.gate.borrow_mut().note = alloc::format!("Could not delete ({e:?})"),
        }
    }
}

impl View for ContactsView {
    fn refresh(&mut self) {
        if self.gate.borrow().perm == Perm::Ready {
            self.reload();
        }
    }

    fn can_refresh(&self) -> bool {
        self.page == Page::List
    }

    fn draw(&mut self, f: &mut Frame) {
        let c = f.content();
        let m = f.margin();
        let perm = self.gate.borrow().perm;
        self.rows.clear();
        self.list_at = Rect::default();
        self.keys = [Rect::default(); 3];
        if self.page == Page::Edit && perm == Perm::Ready {
            let top = f.title(if self.edit_id == 0 { "New contact" } else { "Contact" });
            let fh = 130;
            let hints = ["Name", "Number", "E-mail"];
            for i in 0..3 {
                self.field_at[i] = Rect::new(c.x, top + i as i32 * (fh + m / 2), c.w, fh);
                let field = self.fields[i].clone();
                f.text_field(self.field_at[i], &field, hints[i]);
            }
            let by = top + 3 * (fh + m / 2) + m / 2;
            let bh = 110;
            let half = (c.w - m / 2) / 2;
            self.keys[0] = Rect::new(c.x, by, half, bh);
            self.keys[1] = Rect::new(c.x + half + m / 2, by, c.w - half - m / 2, bh);
            f.button(self.keys[0], Tone::Accent, "Save", self.pressed == Some(0));
            f.button(self.keys[1], Tone::Control, "Cancel", self.pressed == Some(1));
            if self.edit_id != 0 {
                self.keys[2] = Rect::new(c.x, by + bh + m / 2, c.w, bh);
                f.button(self.keys[2], Tone::Card, "Delete", self.pressed == Some(2));
            }
            let note = self.gate.borrow().note.clone();
            if !note.is_empty() {
                let ny = if self.edit_id != 0 { self.keys[2].y + bh + m } else { by + bh + m };
                f.text(c.x, ny, FaceId::Body, Ink::Dim, &note);
            }
            return;
        }
        let top = f.title("Contacts");
        match perm {
            Perm::Asking => f.text(c.x, top, FaceId::Body, Ink::Dim, "Waiting for your answer"),
            Perm::Refused => {
                f.text(c.x, top, FaceId::Body, Ink::Dim, "Contacts is not allowed to keep your contacts.");
                f.text(c.x, top + 60, FaceId::Body, Ink::Dim, "Allow it in Settings, Apps, Contacts.");
            }
            Perm::Ready => {
                let safe = f.safe();
                let bh = 110;
                self.keys[0] = Rect::new(c.x, safe.y + safe.h - bh - m / 2, c.w, bh);
                let list = self.gate.borrow().list.clone();
                let note = self.gate.borrow().note.clone();
                if list.is_empty() {
                    f.text(c.x, top, FaceId::Body, Ink::Dim, "No contacts yet");
                } else {
                    let rh = 130;
                    let step = rh + 4;
                    self.list_at = Rect::new(c.x, top, c.w, (self.keys[0].y - m / 2 - top).max(0));
                    let list_at = self.list_at;
                    let mut rows = Vec::new();
                    let mut scroll = self.scroll;
                    let pressed_row = self.pressed_row;
                    f.scrolled(list_at, &mut scroll, list.len() as i32 * step, |f, ytop| {
                        let vis = f.visible();
                        for (i, p) in list.iter().enumerate() {
                            let y = ytop + i as i32 * step;
                            if y + rh < vis.y || y > vis.bottom() {
                                continue;
                            }
                            let name = if p.name.is_empty() { p.phone.as_str() } else { p.name.as_str() };
                            let sub = if p.name.is_empty() { "" } else if !p.phone.is_empty() { p.phone.as_str() } else { p.email.as_str() };
                            f.row(Rect::new(list_at.x, y, list_at.w, rh), name, sub, "", true, pressed_row == Some(i));
                            rows.push((Rect::new(0, i as i32 * step, list_at.w, rh), i));
                        }
                    });
                    self.scroll = scroll;
                    self.rows = rows;
                }
                f.button(self.keys[0], Tone::Accent, "New contact", self.pressed == Some(0));
                if !note.is_empty() {
                    f.text(c.x, self.keys[0].y - 60, FaceId::Body, Ink::Dim, &note);
                }
            }
        }
    }

    fn animating(&self, now: u64) -> bool {
        self.scroll.moving(now)
    }

    fn pointer(&mut self, id: u8, phase: Phase, x: i32, y: i32) -> bool {
        // the buttons (both pages): lit while a finger that went down on one is on it, acting when it lifts there
        let hit = (0..3).find(|&i| inside(self.keys[i], x, y));
        match phase {
            Phase::Down => {
                if self.pressed != hit {
                    self.pressed = hit;
                    if hit.is_some() {
                        return true;
                    }
                }
            }
            Phase::Up | Phase::Cancel => {
                let was = self.pressed.take();
                if phase == Phase::Up && was.is_some() && was == hit {
                    match (self.page, was.unwrap()) {
                        (Page::List, 0) => self.open(None),
                        (Page::Edit, 0) => self.save(),
                        (Page::Edit, 1) => {
                            self.page = Page::List;
                            self.gate.borrow_mut().note.clear();
                        }
                        (Page::Edit, _) => {
                            let id = self.edit_id;
                            self.delete(id);
                            self.page = Page::List;
                        }
                        _ => {}
                    }
                    return true;
                }
                if was.is_some() {
                    return true;
                }
            }
            _ => {}
        }
        if self.page == Page::Edit {
            if phase == Phase::Up && hit.is_none() {
                let mut ch = false;
                for i in 0..3 {
                    ch |= self.fields[i].tap(self.field_at[i], x, y);
                }
                return ch;
            }
            return false;
        }
        // the list: scrolls; a tap opens the person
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
                    let c = self.gate.borrow().list.get(i).cloned();
                    if let Some(c) = c {
                        self.open(Some(&c));
                    }
                }
                true
            }
            Touch::None => {
                let was = self.pressed_row.take();
                was.is_some()
            }
        }
    }

    fn key(&mut self, code: u32, down: bool, mods: u32) -> bool {
        if self.page != Page::Edit {
            return false;
        }
        for i in 0..3 {
            match self.fields[i].key(code, down, mods) {
                Edit::Ignored => continue,
                Edit::Submit => {
                    if i == 2 {
                        self.save();
                    }
                    return true;
                }
                Edit::Changed | Edit::Done => return true,
            }
        }
        false
    }

    fn back(&mut self) -> bool {
        if self.page == Page::Edit {
            self.page = Page::List;
            self.gate.borrow_mut().note.clear();
            return true;
        }
        false
    }

    fn context_menu(&mut self, x: i32, y: i32) -> Option<Menu> {
        if self.page == Page::Edit {
            let i = (0..3).find(|&i| inside(self.field_at[i], x, y))?;
            return Some(app::field_menu(FIELD + i as u32, &self.fields[i]));
        }
        if !inside(self.list_at, x, y) {
            return None;
        }
        let (cx, cy) = (x - self.list_at.x, y - self.list_at.y + self.scroll.offset());
        let &(_, i) = self.rows.iter().find(|(r, _)| r.contains(cx, cy))?;
        let has_number = self.gate.borrow().list.get(i).is_some_and(|c| !c.phone.is_empty());
        Some(Menu::new(i as u32).item_if("Copy number", has_number).item("Delete"))
    }

    fn menu_chosen(&mut self, tag: u32, item: usize) -> bool {
        if tag >= FIELD {
            let i = (tag - FIELD) as usize;
            return i < 3 && app::field_menu_chosen(&mut self.fields[i], item);
        }
        let c = self.gate.borrow().list.get(tag as usize).cloned();
        let Some(c) = c else { return false };
        match item {
            0 => {
                let _ = clipboard::set(&c.phone);
                false
            }
            _ => {
                self.delete(c.id);
                true
            }
        }
    }
}

#[derive(Default)]
struct ContactsApp {
    win: Option<AppWindow>,
}

impl UIAbility for ContactsApp {
    fn on_create(&mut self, ctx: &AppContext) {
        let gate = Rc::new(RefCell::new(Gate { perm: Perm::Asking, list: Vec::new(), note: String::new() }));
        let view = ContactsView {
            gate: gate.clone(),
            page: Page::List,
            edit_id: 0,
            fields: [TextField::with_max(40), TextField::with_max(24), TextField::with_max(60)],
            field_at: [Rect::default(); 3],
            keys: [Rect::default(); 3],
            pressed: None,
            rows: Vec::new(),
            pressed_row: None,
            list_at: Rect::default(),
            scroll: Scroll::default(),
        };
        let win = app::open(ctx, "Contacts", view);
        self.win = Some(win.clone());
        println!("[contacts] started");
        // (the permission is asked for from the main task: the program manager knows the app by it)
        ctx.spawn(async move {
            loop {
                match permissions::request(Permission::Contacts) {
                    Answer::Allowed => {
                        let mut g = gate.borrow_mut();
                        g.perm = Perm::Ready;
                        g.list = contacts::list().unwrap_or_default();
                        println!("[contacts] allowed: {} contacts", g.list.len());
                        break;
                    }
                    Answer::Asking => metallium_programs::async_rt::sleep(30).await,
                    Answer::Refused => {
                        gate.borrow_mut().perm = Perm::Refused;
                        println!("[contacts] the user does not allow contacts");
                        break;
                    }
                }
            }
            win.invalidate();
        });
    }
}

metallium_app!(ContactsApp);
