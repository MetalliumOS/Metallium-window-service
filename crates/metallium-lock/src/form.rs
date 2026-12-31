//! The Add user form: SystemUI asks for it (`op::ADD_USER`), the window service opens it here ([`Lock::open_add_user`]). It is drawn by this client, in a window of its
//! own (an overlay over everything but the lock), with the system keyboard: the new user's passphrase is typed here and goes to the window service only
//! (`op::CREATE_USER`), never through a program. Made, the account's recovery key is shown once (`recovery`).

use super::*;

/// How long the form takes to come in or go (milliseconds), and how far it rises: this part of the screen's height.
const FORM_MS: u64 = 250;
const FORM_RISE: i32 = 12;

/// The wallpaper, blurred, under the accent's tint over `r`, as the accent's squares and buttons are in Settings; solid accent where there is no wallpaper.
pub(crate) fn accent_glass(l: &mut CommandList, th: &Theme, r: Rect, backdrop: Option<(metallium_draw::ImageId, Rect)>) {
    match backdrop {
        Some((id, at)) => {
            let _ = l.push_clip(r);
            let _ = l.blit_scaled(id, at, 0, 255);
            let _ = l.fill_round(r, 0, th.accent, th.tile_alpha as u32);
            let _ = l.pop_clip();
        }
        None => {
            let _ = l.fill(r, th.accent);
        }
    }
}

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
        if self.locked || self.adding_user() {
            return;
        }
        // (one that is still going is gone at once)
        self.close_form(t);
        let (w, h) = self.size;
        let form = match self.form {
            Some(f) => f,
            None => match self.conn.create(t, Kind::Overlay, (w as u32, h as u32), None) {
                Ok(f) => {
                    let _ = self.conn.set_title(t, f, "Add child account");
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
        self.keyboard_glass(t, form);
        self.draw_form(t);
        // (not yet to be seen: the first step brings it in)
        self.form_move = Some((false, None));
        // (the compositor keeps the finished picture and only moves it, as SystemUI's shade: a picture drawn again each frame stutters)
        let _ = self.conn.set_layer_slide(t, form, (0, 0, w as u32, h as u32), 0);
        let _ = self.conn.set_fade(t, form, 255);
        let _ = self.conn.set_rect(t, form, 0, h / FORM_RISE, w as u32, h as u32);
    }

    /// Whether the Add user form shows.
    pub fn adding_user(&self) -> bool {
        self.adding.is_some() && !self.form_going()
    }

    pub(crate) fn form_going(&self) -> bool {
        self.form_move.is_some_and(|m| m.0)
    }

    /// Cancel, Done, back and home: what was typed is cleared now, and the form leaves; [`move_form`](Self::move_form) takes it down when it is gone.
    pub(crate) fn leave_form(&mut self) {
        if !self.adding_user() {
            return;
        }
        if let Some(a) = self.adding.as_mut() {
            a.forget();
        }
        self.pressed = None;
        self.form_move = Some((true, None));
    }

    /// The form's next step in or out: it rises a little way as it fades in, and sinks as it goes.
    pub(crate) fn move_form(&mut self, t: &mut dyn Transport, now: u64) {
        let (Some((going, start)), Some(form)) = (self.form_move, self.form) else { return };
        // (the clock starts a step later: `now` of this one was read before the form's picture was made, which takes long enough to eat the whole move)
        let start = match start {
            None => {
                self.form_move = Some((going, Some(u64::MAX)));
                return;
            }
            Some(u64::MAX) => now,
            Some(s) => s,
        };
        let p = (now.saturating_sub(start) * 256 / FORM_MS).min(256) as i32;
        if p == 256 && going {
            return self.close_form(t);
        }
        // (slow at both ends, so that the whole of it is seen)
        let eased = p * p * (768 - 2 * p) / 65536;
        let away = if going { eased } else { 256 - eased };
        let (w, h) = self.size;
        let _ = self.conn.set_fade(t, form, (away * 255 / 256) as u8);
        let _ = self.conn.set_rect(t, form, 0, h / FORM_RISE * away / 256, w as u32, h as u32);
        self.form_move = (p < 256).then_some((going, Some(start)));
    }

    /// The form goes (Cancel, Done, or the screen locks): what was typed is cleared first.
    pub(crate) fn close_form(&mut self, t: &mut dyn Transport) {
        let Some(mut a) = self.adding.take() else { return };
        a.forget();
        self.pressed = None;
        self.form_move = None;
        if let Some(f) = self.form {
            let _ = self.conn.set_rect(t, f, 0, 0, 0, 0);
            let _ = self.conn.clear_glass(t, f, 0);
            let _ = self.conn.clear_glass(t, f, 1);
            let _ = self.conn.draw(t, f, &CommandList::new(), false);
        }
    }

    /// Where the form's parts go: laid out as the login screen is, the heading a row's size at the top. The left edge, the width, the heading's top and side,
    /// the fields' top, a field's height and the space between.
    fn form_plan(&self) -> (i32, i32, i32, i32, i32, i32, i32) {
        let (w, h) = self.size;
        let f = ui::Frame::new((w as u32, h as u32), (0, 0), self.theme);
        let (m, row_h) = (f.margin(), f.row_height());
        let pad = (row_h / 5).max(12);
        let (y0, side, gap) = ((h / 30).max(self.bars.0 + 16), row_h * 11 / 20, 16);
        let top = y0 + side + 24;
        // (three fields and the buttons over the keyboard, on a short screen too)
        let fh = (row_h * 3 / 4).min((self.kb_rect().y - 12 - top - 3 * gap) / 4).max(40);
        (m + pad, w - 2 * (m + pad), y0, side, top, fh, gap)
    }

    /// The form's fields (name, passphrase, the passphrase again).
    pub(crate) fn form_fields(&self) -> [Rect; 3] {
        let (x, w, _, _, top, fh, gap) = self.form_plan();
        core::array::from_fn(|i| Rect::new(x, top + i as i32 * (fh + gap), w, fh))
    }

    /// The buttons under the fields: Cancel and Add (once the account is made, one: Done).
    pub(crate) fn form_buttons(&self) -> (Rect, Rect) {
        let (x, w, _, _, _, fh, gap) = self.form_plan();
        let made = self.adding.as_ref().is_some_and(|a| a.made.is_some());
        let y = if made { self.size.1 * 2 / 3 } else { self.form_fields()[2].bottom() + gap };
        let bw = (w - gap) / 2;
        (Rect::new(x, y, bw, fh), Rect::new(x + w - bw, y, bw, fh))
    }

    pub(crate) fn draw_form(&mut self, t: &mut dyn Transport) {
        let Some(form) = self.form.filter(|_| self.adding.is_some()) else { return };
        let backdrop = self.backdrop(t, form);
        let l = self.form_picture(backdrop);
        let _ = self.conn.draw(t, form, &l, false);
        self.dirty = false;
    }

    /// The form as it looks now.
    pub(crate) fn form_picture(&self, backdrop: Option<(metallium_draw::ImageId, Rect)>) -> CommandList {
        let Some(a) = self.adding.as_ref() else { return CommandList::new() };
        let th = self.theme;
        let (w, h) = self.size;
        let (x, fw, y0, side, _, _, gap) = self.form_plan();
        let f = self.form_fields();
        let (cancel, add) = self.form_buttons();
        let mut ui_f = ui::Frame::new((w as u32, h as u32), (0, 0), th);
        let _ = ui_f.list().fill(Rect::new(0, 0, w, h), ui::PAGE);
        let sq = Rect::new(x, y0, side, side);
        accent_glass(ui_f.list(), &th, sq, backdrop);
        let inset = side / 5;
        ui_f.icon(Rect::new(x + inset, y0 + inset, side - 2 * inset, side - 2 * inset), Icon::User, Ink::Primary);
        let title = if a.made.is_some() { "Account added" } else { "Add child account" };
        ui_f.text(sq.right() + (side / 4).max(20), y0 + (side - ui::measure(FaceId::Title, "Ag").1) / 2, FaceId::Title, Ink::Primary, title);
        let bh = ui::measure(FaceId::Body, "Ag").1;
        if let Some((name, key)) = &a.made {
            // made: the recovery key, once
            let kh = ui::measure(FaceId::Large, "Ag").1;
            let mut y = y0 + side + 40;
            for line in [&*alloc::format!("{name} can sign in now."), "The recovery key for this account:"] {
                ui_f.text(x, y, FaceId::Body, Ink::Secondary, line);
                y += bh + 8;
            }
            y += 24;
            // (26 characters in groups of four: two lines)
            let (one, two) = key.split_at(key.len().min(19));
            for line in [one, two.trim_start_matches('-')] {
                let _ = ui_f.list().label(x, y, FaceId::Large, th.accent, 255, line);
                y += kh + 10;
            }
            y += 30;
            for line in ["Write it down: it is shown only now.", "It replaces a forgotten passphrase."] {
                ui_f.text(x, y, FaceId::Body, Ink::Secondary, line);
                y += bh + 8;
            }
            accent_glass(ui_f.list(), &th, add, backdrop);
            ui::label_centred(ui_f.list(), add, FaceId::Title, th.ink, Ink::Primary.alpha(&th), "Done");
            return ui_f.into_list();
        }
        for (i, r) in f.iter().enumerate() {
            // (as every text field of the system: the toolkit's body, accent edge on the one typed in, and the cursor)
            let l = ui_f.list();
            let on = a.field == i;
            let inner = ui::field_body(l, &th, *r, on);
            let text = [&a.name, &a.pass, &a.again][i];
            let mut end = inner.x;
            if text.is_empty() {
                ui::label_mid(l, inner.x, *r, ui::FIELD_FACE, ui::field_hint(on), 255, ["Name", "Passphrase", "Passphrase again"][i]);
            } else if i == 0 {
                let s = core::str::from_utf8(text).unwrap_or("?");
                ui::label_mid(l, inner.x, *r, ui::FIELD_FACE, ui::field_ink(on), 255, s);
                end = inner.x + ui::measure(ui::FIELD_FACE, s).0;
            } else {
                let dot = (r.h / 4).clamp(14, 26);
                let step = dot * 17 / 10;
                let shown = (text.len() as i32).min((inner.w / step).max(1));
                for j in 0..shown {
                    let d = Rect::new(inner.x + j * step, r.y + (r.h - dot) / 2, dot, dot);
                    let _ = l.fill_round(d, dot / 2, ui::field_ink(on), 255);
                }
                end = inner.x + shown * step - (step - dot) / 2;
            }
            if on {
                ui::field_cursor(l, &th, *r, end);
            }
        }
        ui_f.button(cancel, Tone::Control, "Cancel", false);
        accent_glass(ui_f.list(), &th, add, backdrop);
        ui::label_centred(ui_f.list(), add, FaceId::Title, th.ink, Ink::Primary.alpha(&th), "Add");
        let k = self.kb_rect();
        let mut l = ui_f.into_list();
        if !a.note.is_empty() {
            // (under the buttons; where the keyboard is in the way, under the heading)
            let under = add.bottom() + gap;
            let y = if self.kb_hidden || under + bh + 8 <= k.y { under } else { y0 + side + 2 };
            let _ = l.label(x, y, FaceId::Body, NOTE, 255, &a.note);
        }
        let _ = fw;
        if !self.kb_hidden {
            let keys = self.keys();
            let pressed: Vec<usize> = self.pressed.into_iter().collect();
            let top = k.y - (w / 90).max(4);
            kbd::draw_on(&mut l, &th, self.layer, &keys, &pressed, Rect::new(0, top, w, h - top), backdrop);
        }
        l
    }

    /// A finger on the form: the keys, the fields and the buttons.
    pub(crate) fn form_pointer(&mut self, t: &mut dyn Transport, phase: Phase, x: i32, y: i32) {
        let made = self.adding.as_ref().is_some_and(|a| a.made.is_some());
        let (cancel, add) = self.form_buttons();
        if phase == Phase::Up && self.pressed.is_none() && !self.swiping() {
            self.swipe = None;
            if made {
                if add.contains(x, y) {
                    self.leave_form();
                }
                return;
            }
            if cancel.contains(x, y) {
                return self.leave_form();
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
                    x if x == metallium_window::proto::E_PERM => "Only an administrator can add accounts",
                    x if x == metallium_window::proto::E_INVAL => "That name is not allowed",
                    _ => "The account could not be added",
                });
                a.field = 0;
            }
        }
        self.dirty = true;
    }
}
