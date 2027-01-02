//! A dialog box: a panel that comes down from the top over the app's page, which darkens, with a title, a message and one or two buttons
//! ([`crate::os::app::AppWindow::dialog`], [`crate::os::app::View::answered`]). Nothing in it is chosen, so nothing in it is Magic: its buttons are grey.
use crate::lang::tr;
use crate::ui::{self, Frame, Icon, Ink, Theme, Tone};
use alloc::string::String;
use alloc::vec::Vec;
use metallium_draw::{CommandList, FaceId, Rect};

/// What a dialog says and asks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dialog {
    pub title: String,
    pub message: String,
    ok: String,
    cancel: Option<String>,
}

/// Where its parts are on a window.
pub struct Layout {
    pub panel: Rect,
    pub ok: Rect,
    /// Empty where there is only one button.
    pub cancel: Rect,
}

/// How dark the page behind gets (of 255).
const SCRIM: u32 = 170;

impl Dialog {
    /// One that asks: "OK" and "Cancel".
    pub fn new(title: &str, message: &str) -> Dialog {
        Dialog { title: String::from(title), message: String::from(message), ok: String::from(tr("OK")), cancel: Some(String::from(tr("Cancel"))) }
    }

    /// The word on the button that says yes ("Delete").
    pub fn ok(mut self, label: &str) -> Dialog {
        self.ok = String::from(label);
        self
    }

    /// The word on the button that says no.
    pub fn cancel(mut self, label: &str) -> Dialog {
        self.cancel = Some(String::from(label));
        self
    }

    /// One that only tells: a single button.
    pub fn notice(mut self) -> Dialog {
        self.cancel = None;
        self
    }

    pub fn layout(&self, size: (i32, i32), insets: (i32, i32)) -> Layout {
        let m = (size.0 / 24).max(16);
        let w = size.0 - 2 * m;
        let lines = ui::wrap(FaceId::Body, &self.message, w).len() as i32;
        let bh = 130;
        // (a very long message is cut off where the buttons must go)
        let above = insets.0 + m + ui::line_step(FaceId::Large) + m;
        let text = (lines * ui::line_step(FaceId::Body)).min((size.1 - above - 2 * m - bh - insets.1).max(0));
        let by = above + text + m;
        let half = (w - m / 2) / 2;
        let (ok, cancel) = match self.cancel {
            Some(_) => (Rect::new(m, by, half, bh), Rect::new(m + w - half, by, half, bh)),
            None => (Rect::new(m + w - half, by, half, bh), Rect::default()),
        };
        Layout { panel: Rect::new(0, 0, size.0, by + bh + m), ok, cancel }
    }

    /// The button at (x, y): true the one that says yes.
    pub fn button_at(&self, size: (i32, i32), insets: (i32, i32), x: i32, y: i32) -> Option<bool> {
        let l = self.layout(size, insets);
        if l.ok.contains(x, y) {
            Some(true)
        } else {
            l.cancel.contains(x, y).then_some(false)
        }
    }

    /// The picture of its window (the whole of the app's), `t` (of 1000) of the way in: the page darkens and the panel comes down.
    pub fn list(&self, theme: &Theme, size: (i32, i32), insets: (i32, i32), pressed: Option<bool>, t: i32) -> CommandList {
        let t = t.clamp(0, 1000);
        let l = self.layout(size, insets);
        let dy = -(l.panel.h * (1000 - t) / 1000);
        let down = |r: Rect| Rect::new(r.x, r.y + dy, r.w, r.h);
        let mut f = Frame::new((size.0 as u32, size.1 as u32), (insets.0 as u32, insets.1 as u32), *theme);
        let _ = f.list().fill_round(Rect::new(0, 0, size.0, size.1), 0, 0x000000, SCRIM * t as u32 / 1000);
        let _ = f.list().fill(down(l.panel), ui::CHROME);
        let m = (size.0 / 24).max(16);
        let mut y = insets.0 + m + dy;
        f.text_fit(m, y, size.0 - 2 * m, FaceId::Large, Ink::Primary, &self.title);
        y += ui::line_step(FaceId::Large) + m;
        let _ = f.list().push_clip(Rect::new(m, y, size.0 - 2 * m, (l.ok.y + dy - m / 2 - y).max(0)));
        f.paragraph(m, y, size.0 - 2 * m, FaceId::Body, Ink::Secondary, &self.message);
        let _ = f.list().pop_clip();
        f.button(down(l.ok), Tone::Accent, &self.ok, pressed == Some(true));
        if let Some(c) = &self.cancel {
            f.button(down(l.cancel), Tone::Control, c, pressed == Some(false));
        }
        f.into_list()
    }
}

/// A panel that slides up from the bottom with things to do, each a row with an optional symbol ([`crate::os::app::AppWindow::sheet`],
/// [`crate::os::app::View::sheet_chosen`]). A tap above it, or back, closes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sheet {
    pub title: String,
    items: Vec<(Option<Icon>, String)>,
}

/// How high a sheet's rows are.
const SHEET_ITEM: i32 = 132;

impl Sheet {
    /// One with `title` at its top (empty: none).
    pub fn new(title: &str) -> Sheet {
        Sheet { title: String::from(title), items: Vec::new() }
    }
    pub fn item(mut self, label: &str) -> Sheet {
        self.items.push((None, String::from(label)));
        self
    }
    pub fn icon_item(mut self, icon: Icon, label: &str) -> Sheet {
        self.items.push((Some(icon), String::from(label)));
        self
    }

    /// The panel, and its rows (as many as fit).
    pub fn layout(&self, size: (i32, i32), insets: (i32, i32)) -> (Rect, Vec<Rect>) {
        let m = (size.0 / 24).max(16);
        let head = if self.title.is_empty() { m / 2 } else { ui::line_step(FaceId::Large) + m };
        let room = size.1 - insets.0 - insets.1 - head - 2 * m;
        let n = self.items.len().min((room / SHEET_ITEM).max(0) as usize) as i32;
        let top = size.1 - insets.1 - head - n * SHEET_ITEM - m / 2;
        let rows = (0..n).map(|i| Rect::new(0, top + head + i * SHEET_ITEM, size.0, SHEET_ITEM)).collect();
        (Rect::new(0, top, size.0, size.1 - top), rows)
    }

    /// The row at (x, y).
    pub fn item_at(&self, size: (i32, i32), insets: (i32, i32), x: i32, y: i32) -> Option<usize> {
        self.layout(size, insets).1.iter().position(|r| r.contains(x, y))
    }

    /// The picture of its window (the whole of the app's), `t` (of 1000) of the way up.
    pub fn list(&self, theme: &Theme, size: (i32, i32), insets: (i32, i32), pressed: Option<usize>, t: i32) -> CommandList {
        let t = t.clamp(0, 1000);
        let (panel, rows) = self.layout(size, insets);
        let dy = panel.h * (1000 - t) / 1000;
        let down = |r: Rect| Rect::new(r.x, r.y + dy, r.w, r.h);
        let mut f = Frame::new((size.0 as u32, size.1 as u32), (insets.0 as u32, insets.1 as u32), *theme);
        let _ = f.list().fill_round(Rect::new(0, 0, size.0, size.1), 0, 0x000000, SCRIM * t as u32 / 1000);
        let _ = f.list().fill(down(panel), ui::CHROME);
        let m = (size.0 / 24).max(16);
        if !self.title.is_empty() {
            f.text_fit(m, panel.y + dy + m / 2, size.0 - 2 * m, FaceId::Large, Ink::Primary, &self.title);
        }
        for (i, (r, (icon, label))) in rows.iter().zip(&self.items).enumerate() {
            let r = down(*r);
            if pressed == Some(i) {
                let _ = f.list().fill(r, ui::CONTROL);
            }
            let side = r.h * 2 / 5;
            let mut x = m;
            if let Some(icon) = icon {
                f.icon(Rect::new(x, r.y + (r.h - side) / 2, side, side), *icon, Ink::Primary);
                x += side + m;
            }
            f.text_fit(x, r.y + (r.h - ui::line_step(FaceId::Title)) / 2, size.0 - x - m, FaceId::Title, Ink::Primary, label);
        }
        f.into_list()
    }
}

/// Where a short notice of `text` goes: a strip above the bottom of the safe part.
pub fn notice_rect(size: (i32, i32), insets: (i32, i32), text: &str) -> Rect {
    let m = (size.0 / 24).max(16);
    let w = size.0 - 2 * m;
    let h = ui::wrap(FaceId::Body, text, w - 2 * m).len().min(4) as i32 * ui::line_step(FaceId::Body) + 2 * m;
    Rect::new(m, size.1 - insets.1 - h - m, w, h)
}

/// The picture of a notice's own window, of `size`, `t` (of 1000) of the way in: it rises into its place.
pub fn notice_list(theme: &Theme, size: (i32, i32), text: &str, t: i32) -> CommandList {
    let t = t.clamp(0, 1000);
    let m = size.0 / 22;
    let dy = size.1 * (1000 - t) / 1000;
    let mut f = Frame::new((size.0 as u32, size.1 as u32), (0, 0), *theme);
    let _ = f.list().fill(Rect::new(0, dy, size.0, size.1), ui::CONTROL);
    f.paragraph(m, m + dy, size.0 - 2 * m, FaceId::Body, Ink::Primary, text);
    f.into_list()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_sheet_stands_on_the_bottom_and_a_notice_above_it() {
        use super::*;
        let (size, insets) = ((1080, 2340), (80, 120));
        let s = Sheet::new("Photo").icon_item(Icon::Share, "Share").item("Rename").item("Delete");
        let (panel, rows) = s.layout(size, insets);
        assert_eq!(panel.y + panel.h, 2340);
        assert_eq!(rows.len(), 3);
        assert!(rows[2].y + rows[2].h <= 2340 - 120);
        assert_eq!(s.item_at(size, insets, 500, rows[1].y + 5), Some(1));
        assert_eq!(s.item_at(size, insets, 500, panel.y - 10), None);
        let many = (0..40).fold(Sheet::new(""), |s, _| s.item("x"));
        assert!(many.layout(size, insets).0.y >= insets.0, "never taller than the screen");
        let n = notice_rect(size, insets, "Saved");
        assert!(n.y + n.h <= 2340 - 120 && n.w < 1080);
    }

    use super::*;

    #[test]
    fn a_dialog_has_its_buttons_under_its_message() {
        let (size, insets) = ((1080, 2340), (80, 120));
        let short = Dialog::new("Delete?", "This cannot be undone.");
        let long = Dialog::new("Delete?", &"This cannot be undone. ".repeat(12));
        let (a, b) = (short.layout(size, insets), long.layout(size, insets));
        assert!(b.ok.y > a.ok.y, "a longer message, lower buttons");
        assert!(a.panel.contains(a.ok.x, a.ok.y) && a.ok.x + a.ok.w < a.cancel.x);
        assert_eq!(short.button_at(size, insets, a.ok.x + 5, a.ok.y + 5), Some(true));
        assert_eq!(short.button_at(size, insets, a.cancel.x + 5, a.cancel.y + 5), Some(false));
        assert_eq!(short.button_at(size, insets, 540, 2000), None);
        // (one that only tells has no second button)
        let n = short.clone().notice();
        assert!(n.layout(size, insets).cancel.is_empty());
        assert_eq!(n.button_at(size, insets, a.ok.x + 5, a.ok.y + 5), None);
        // (however long, the buttons stay on the screen)
        let huge = Dialog::new("Terms", &"word ".repeat(2000)).layout(size, insets);
        assert!(huge.ok.y + huge.ok.h <= size.1 - insets.1);
    }

    #[test]
    fn a_field_of_several_lines_breaks_wraps_and_moves_between_lines() {
        use crate::ui::{keymap::*, Edit, TextField};
        let r = Rect::new(0, 0, 600, 300);
        let mut f = TextField::multiline(200);
        let frame = |f: &TextField| {
            let mut fr = Frame::new((1080, 2340), (0, 0), Theme::default());
            fr.text_field(r, f, "Note");
            fr.wants_input()
        };
        assert!(f.tap(r, 30, 30));
        f.insert_str("first line\r\nsecond");
        assert_eq!(f.text(), "first line\nsecond");
        assert_eq!(f.key(ENTER, true, 0), Edit::Changed);
        f.insert_str("third");
        assert_eq!(f.text(), "first line\nsecond\nthird");
        assert!(frame(&f), "the keyboard is up");
        // up a line, and down again: the cursor keeps its place across
        f.key(UP, true, 0);
        f.key(UP, true, 0);
        assert!(f.cursor() <= "first line".len(), "{}", f.cursor());
        f.key(DOWN, true, 0);
        assert!((11..=17).contains(&f.cursor()), "{}", f.cursor());
        // a tap at the start of the top line puts the cursor there
        f.tap(r, 0, 30);
        assert_eq!(f.cursor(), 0);
        // more lines than show: the cursor's stays in sight, and a tap on the top one brings in the one before
        for _ in 0..12 {
            f.key(ENTER, true, 0);
        }
        frame(&f);
        f.key(END, true, 0);
        frame(&f);
        f.tap(r, 30, 30);
        let was = f.cursor();
        frame(&f);
        f.tap(r, 30, 30);
        assert!(f.cursor() < was, "{} {was}", f.cursor());
        // (a view that draws a copy of its field keeps what that drawing found)
        f.key(END, true, 0);
        let copy = f.clone();
        frame(&copy);
        assert_eq!(f, copy);
    }

    #[test]
    fn lines_break_between_words_and_long_text_is_cut_short() {
        let face = FaceId::Body;
        let w = ui::measure(face, "one two three").0;
        let text = "one two three four five\n\nsupercalifragilisticexpialidocious";
        let lines = ui::wrap(face, text, w);
        let said: alloc::vec::Vec<&str> = lines.iter().map(|&(a, b)| &text[a..b]).collect();
        assert_eq!(said[0], "one two three ");
        assert_eq!(said[1], "four five");
        assert_eq!(said[2], "");
        assert!(said.len() > 4 && said[3..].concat() == "supercalifragilisticexpialidocious", "{said:?}");
        assert!(said.iter().all(|l| ui::measure(face, l.trim_end()).0 <= w), "{said:?}");
        assert_eq!(ui::wrap(face, "", w), [(0, 0)]);
        assert_eq!(ui::elide(face, "one", w), "one");
        let cut = ui::elide(face, "one two three four five", w);
        assert!(cut.ends_with("...") && ui::measure(face, &cut).0 <= w, "{cut}");
    }
}
