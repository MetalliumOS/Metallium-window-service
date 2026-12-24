//! The Add user form: SystemUI asks for it (`op::ADD_USER`), the window service opens it here ([`Lock::open_add_user`]). It is drawn by this client, in a window of its
//! own (an overlay over everything but the lock), with the system keyboard: the new user's passphrase is typed here and goes to the window service only
//! (`op::CREATE_USER`), never through a program. Made, the account's recovery key is shown once (`recovery`).

use super::*;

/// The form's state: what was typed in its three fields, which one is typed in, what it says under them, and, once the account is made, its name and recovery key.
#[derive(Default)]
pub(crate) struct AddUser {
    pub(crate) name: Vec<u8>,
    pub(crate) pass: Vec<u8>,
    pub(crate) again: Vec<u8>,
    pub(crate) field: usize,
    pub(crate) note: String,
    pub(crate) made: Option<(String, String)>,
}

impl AddUser {
    fn forget(&mut self) {
        self.pass.iter_mut().chain(self.again.iter_mut()).for_each(|b| *b = 0);
        self.pass.clear();
        self.again.clear();
    }
}

/// A name the session service takes: lower-case letters, digits, `-` and `_`, a letter first, at most 16.
pub(crate) fn valid_name(n: &[u8]) -> bool {
    !n.is_empty() && n.len() <= MAX_NAME && n[0].is_ascii_lowercase() && n.iter().all(|&c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'_')
}

impl Lock {
    /// SystemUI's Add user: show the form (not while locked: the lock is in front then).
    pub fn open_add_user(&mut self, t: &mut dyn Transport) {
        if self.locked || self.adding.is_some() {
            return;
        }
        let (w, h) = self.size;
        let form = match self.form {
            Some(f) => f,
            None => match self.conn.create(t, Kind::Overlay, (w as u32, h as u32), None) {
                Ok(f) => {
                    let _ = self.conn.set_title(t, f, "Add user");
                    self.form = Some(f);
                    f
                }
                Err(_) => return,
            },
        };
        self.adding = Some(AddUser::default());
        self.layer = Layer::default();
        self.pressed = None;
        self.kb_hidden = false;
        self.theme = self.conn.theme(t).unwrap_or(self.theme);
        let mut g = self.theme.glass(0);
        g.blur = g.blur.max(3);
        let _ = self.conn.set_glass(t, form, 0, (0, 0, w, h), g);
        self.keyboard_glass(t, form);
        self.draw_form(t);
        let _ = self.conn.set_rect(t, form, 0, 0, w as u32, h as u32);
    }

    /// Whether the Add user form shows.
    pub fn adding_user(&self) -> bool {
        self.adding.is_some()
    }

    /// The form goes (Cancel, Done, or the screen locks): what was typed is cleared first.
    pub(crate) fn close_form(&mut self, t: &mut dyn Transport) {
        let Some(mut a) = self.adding.take() else { return };
        a.forget();
        self.pressed = None;
        if let Some(f) = self.form {
            let _ = self.conn.set_rect(t, f, 0, 0, 0, 0);
            let _ = self.conn.clear_glass(t, f, 0);
            let _ = self.conn.clear_glass(t, f, 1);
            let _ = self.conn.draw(t, f, &CommandList::new(), false);
        }
    }

    /// The form's fields (name, passphrase, the passphrase again).
    pub(crate) fn form_fields(&self) -> [Rect; 3] {
        let (w, h) = self.size;
        let portrait = h > w;
        let (fw, fh) = (if portrait { w * 8 / 10 } else { w / 2 }, if portrait { 120 } else { 80 });
        let y0 = if portrait { h / 12 + 150 } else { h / 12 + 90 };
        let step = fh + if portrait { 40 } else { 24 };
        core::array::from_fn(|i| Rect::new(w / 2 - fw / 2, y0 + i as i32 * step, fw, fh))
    }

    /// The buttons under the fields: Cancel and Add (once the account is made, one: Done).
    pub(crate) fn form_buttons(&self) -> (Rect, Rect) {
        let f = self.form_fields();
        let (x, fw) = (f[0].x, f[0].w);
        let made = self.adding.as_ref().is_some_and(|a| a.made.is_some());
        let y = if made { self.size.1 / 2 } else { (f[2].bottom() + 110).min(self.kb_rect().y - 140) };
        let bw = (fw - 40) / 2;
        (Rect::new(x, y, bw, 110), Rect::new(x + fw - bw, y, bw, 110))
    }

    pub(crate) fn draw_form(&mut self, t: &mut dyn Transport) {
        let (Some(a), Some(form)) = (self.adding.as_ref(), self.form) else { return };
        let th = self.theme;
        let mut l = CommandList::new();
        let f = self.form_fields();
        let x = f[0].x;
        let ty = self.size.1 / 12;
        let (cancel, add) = self.form_buttons();
        let button = |l: &mut CommandList, r: Rect, label: &str, main: bool| {
            let (bc, ba) = if main { (th.accent, 255) } else { th.control_fill() };
            let _ = l.fill_round(r, r.h / 2, bc, ba);
            ui::label_centred(l, r, FaceId::Title, th.ink, Ink::Primary.alpha(&th), label);
        };
        if let Some((name, key)) = &a.made {
            // made: the recovery key, once
            // (the screen's title; what it means as body text; the key, big, in the accent)
            let (bh, kh) = (ui::measure(FaceId::Body, "Ag").1, ui::measure(FaceId::Large, "Ag").1);
            let _ = l.label(x, ty, FaceId::Display, th.ink, Ink::Primary.alpha(&th), "User added");
            let mut y = ty + ui::measure(FaceId::Display, "Ag").1 + 30;
            for line in [&*alloc::format!("{name} can log in now."), "Their recovery key:"] {
                let _ = l.label(x, y, FaceId::Body, th.ink, Ink::Secondary.alpha(&th), line);
                y += bh + 6;
            }
            y += 24;
            // (26 characters in groups of four: two lines)
            let (one, two) = key.split_at(key.len().min(19));
            for line in [one, two.trim_start_matches('-')] {
                let _ = l.label(x, y, FaceId::Large, th.accent, 255, line);
                y += kh + 10;
            }
            y += 30;
            for line in ["Write it down: it is shown only now.", "It replaces a forgotten passphrase."] {
                let _ = l.label(x, y, FaceId::Body, th.ink, Ink::Secondary.alpha(&th), line);
                y += bh + 6;
            }
            button(&mut l, add, "Done", true);
            let _ = self.conn.draw(t, form, &l, false);
            self.dirty = false;
            return;
        }
        let _ = l.label(x, ty, FaceId::Display, th.ink, Ink::Primary.alpha(&th), "Add user");
        for (i, r) in f.iter().enumerate() {
            // (as every text field of the system: the toolkit's body, accent edge on the one typed in, and the cursor)
            let inner = ui::field_body(&mut l, &th, *r, a.field == i);
            let text = [&a.name, &a.pass, &a.again][i];
            let (step, cap) = (44, (inner.w / 44).max(1));
            let mut end = inner.x;
            if text.is_empty() {
                let hint = ["User name", "Passphrase", "Passphrase again"][i];
                ui::label_mid(&mut l, inner.x, *r, ui::FIELD_FACE, ui::field_hint(a.field == i), 255, hint);
            } else if i == 0 {
                let s = core::str::from_utf8(text).unwrap_or("?");
                ui::label_mid(&mut l, inner.x, *r, ui::FIELD_FACE, ui::field_ink(a.field == i), 255, s);
                end = inner.x + ui::measure(ui::FIELD_FACE, s).0;
            } else {
                let shown = (text.len() as i32).min(cap);
                for j in 0..shown {
                    let d = Rect::new(inner.x + j * step, r.y + r.h / 2 - 13, 26, 26);
                    let _ = l.fill_round(d, 13, ui::field_ink(a.field == i), 255);
                }
                end = inner.x + shown * step - 8;
            }
            if a.field == i {
                ui::field_cursor(&mut l, &th, *r, end);
            }
        }
        if !a.note.is_empty() {
            let _ = l.label(x, f[2].bottom() + 30, FaceId::Body, 0xFF9A90, 255, &a.note);
        }
        button(&mut l, cancel, "Cancel", false);
        button(&mut l, add, "Add", true);
        if !self.kb_hidden {
            let keys = self.keys();
            let pressed: Vec<usize> = self.pressed.into_iter().collect();
            kbd::draw_into(&mut l, &th, self.layer, &keys, &pressed);
        }
        let _ = self.conn.draw(t, form, &l, false);
        self.dirty = false;
    }

    /// A finger on the form: the keys, the fields and the buttons.
    pub(crate) fn form_pointer(&mut self, t: &mut dyn Transport, phase: Phase, x: i32, y: i32) {
        let made = self.adding.as_ref().is_some_and(|a| a.made.is_some());
        let (cancel, add) = self.form_buttons();
        if phase == Phase::Up && self.pressed.is_none() && !self.swiping() {
            self.swipe = None;
            if made {
                if add.contains(x, y) {
                    self.close_form(t);
                }
                return;
            }
            if cancel.contains(x, y) {
                return self.close_form(t);
            }
            if add.contains(x, y) {
                return self.submit_form(t);
            }
            if let (Some(i), Some(a)) = (self.form_fields().iter().position(|r| r.contains(x, y)), self.adding.as_mut()) {
                a.field = i;
                self.dirty = true;
                self.show_keyboard(t);
            }
            return;
        }
        if made {
            return;
        }
        if let Some(k) = self.key_pointer(t, phase, x, y) {
            self.form_key(t, k);
        }
        if self.hide_asked {
            self.hide_keyboard(t);
        }
    }

    /// A key on the form.
    pub(crate) fn form_key(&mut self, t: &mut dyn Transport, k: Key) {
        let shift = self.layer.shift && !self.layer.symbols;
        let Some(a) = self.adding.as_mut() else { return };
        a.note.clear();
        let field = a.field;
        let buf = match field {
            0 => &mut a.name,
            1 => &mut a.pass,
            _ => &mut a.again,
        };
        match k {
            Key::Char(c) if c.is_ascii() => {
                // (a user name is lower case)
                let c = if field == 0 { c.to_ascii_lowercase() } else if shift { c.to_ascii_uppercase() } else { c };
                if buf.len() < if field == 0 { MAX_NAME } else { MAX } {
                    buf.push(c as u8);
                }
            }
            Key::Space if field > 0 && buf.len() < MAX => buf.push(b' '),
            Key::Backspace => {
                if let Some(b) = buf.last_mut() {
                    *b = 0;
                }
                buf.pop();
            }
            Key::Enter => {
                if field < 2 {
                    a.field += 1;
                } else {
                    return self.submit_form(t);
                }
            }
            _ => {}
        }
        self.layer = kbd::press(self.layer, k).1;
        self.dirty = true;
    }

    fn submit_form(&mut self, t: &mut dyn Transport) {
        let Some(form) = self.form else { return };
        let Some(a) = self.adding.as_mut() else { return };
        let problem = if !valid_name(&a.name) {
            Some("Name: small letters, digits, - or _")
        } else if a.pass.is_empty() {
            Some("Choose a passphrase")
        } else if a.pass != a.again {
            Some("The passphrases differ")
        } else {
            None
        };
        if let Some(p) = problem {
            a.note = String::from(p);
            a.field = if !valid_name(&a.name) { 0 } else if a.pass.is_empty() { 1 } else { 2 };
            self.dirty = true;
            return;
        }
        let (name, pass) = (a.name.clone(), a.pass.clone());
        let r = self.conn.create_user(t, form, &name, &pass);
        let mut pass = pass;
        pass.iter_mut().for_each(|b| *b = 0);
        let Some(a) = self.adding.as_mut() else { return };
        match r {
            Ok(key) => {
                a.forget();
                a.made = Some((String::from(core::str::from_utf8(&name).unwrap_or("?")), crate::recovery::encode(&key)));
            }
            Err(e) => {
                a.note = String::from(match e {
                    x if x == metallium_window::proto::E_EXIST => "That name is taken",
                    x if x == metallium_window::proto::E_PERM => "Only an administrator can add users",
                    x if x == metallium_window::proto::E_INVAL => "That name is not allowed",
                    _ => "The user could not be added",
                });
                a.field = 0;
            }
        }
        self.dirty = true;
    }
}
