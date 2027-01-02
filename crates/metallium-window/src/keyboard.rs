//! The on-screen keyboard's keys (`metallium_window::keyboard`): where they are, which one a finger is on, what each one sends, and how they look. The window and when it
//! shows are SystemUI's; the keys go to the app typing as hardware keys do (`op::TYPE`, [`crate::ui::keymap`]).
//!
//! Three layers: letters (shift for one capital), symbols, and more symbols: between them every printable ASCII character, so any passphrase can be typed. A field
//! may ask for another keyboard ([`InputKind`]: a number pad, `@` for an address). SystemUI's also has the [`Layer::extras`]: other layouts, accented letters on a
//! key that is held, and a page of emoji. The keys are
//! flat (Windows Phone 8.1's): dark grey squares on a near-black ground, white letters (lowercase unless shifted), the pressed key and an active shift in the accent.
//!
//! It is the system's one keyboard: [`Pad`] is all of it (what a finger does, backspace repeating, the layers, the look: the toolkit's own buttons), and
//! [`keys`] where its keys are. SystemUI runs one in its window for apps; a program that takes a secret (the lock screen, the login screen) runs one in its own
//! window, so what is typed there never passes through another program.
use crate::ui::{self, keymap, InputKind, Tone};
use crate::Phase;
use alloc::vec::Vec;
use metallium_draw::{CommandList, FaceId, Rect};

/// A key.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Char(char),
    Shift,
    Backspace,
    Space,
    Enter,
    /// To the symbols (true) or back to the letters.
    Symbols(bool),
    /// From the symbols to the more symbols (true) or back.
    More(bool),
    /// The next layout of letters.
    Lang,
    /// To the emoji (true) or back to the letters.
    Emoji(bool),
}

/// Which keys show.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Layer {
    pub symbols: bool,
    /// The next letter is a capital.
    pub shift: bool,
    /// The second page of symbols (with `symbols`).
    pub more: bool,
    /// The page of emoji.
    pub emoji: bool,
    /// What is being typed.
    pub kind: InputKind,
    /// Which of [`LAYOUTS`] the letters are in.
    pub lang: u8,
    /// Other layouts, accented letters and emoji: SystemUI's keyboard. Not the lock screen's, where a passphrase is typed as it was chosen.
    pub extras: bool,
}

/// The layouts of letters: what the key that changes them says, and the three rows.
pub const LAYOUTS: [(&str, [&str; 3]); 4] = [
    ("EN", ["qwertyuiop", "asdfghjkl", "zxcvbnm"]),
    ("DE", ["qwertzuiop", "asdfghjkl", "yxcvbnm"]),
    ("FR", ["azertyuiop", "qsdfghjklm", "wxcvbn"]),
    ("ES", ["qwertyuiop", "asdfghjklñ", "zxcvbnm"]),
];
/// The emoji page's rows.
pub const EMOJI: [&str; 3] = ["😀😂🙂😉😊😍😘😎🤔😅", "😭😢😡😱😴🙄👍👎👏🙏", "💪👋❤🔥🎉✨⭐☀🌙🍕"];
const SYMBOLS: [&str; 3] = ["1234567890", "@#$_&-+()/", "*\"':;!?"];
const MORE: [&str; 3] = ["[]{}#%^*+=", "_\\|~<>`$&", ".,?!'\"/"];
/// A number pad's characters, row by row (the fourth column of the second and third rows is space and backspace).
const NUMBERS: [&str; 4] = ["123-", "456", "789", ",0."];

/// What a held key offers besides itself.
pub fn variants(c: char) -> &'static str {
    match c {
        'a' => "àáâäãå",
        'c' => "ç",
        'e' => "èéêë€",
        'i' => "ìíîï",
        'n' => "ñ",
        'o' => "òóôöõø",
        's' => "ß",
        'u' => "ùúûü",
        'y' => "ýÿ",
        '?' => "¿",
        '!' => "¡",
        '$' => "€£¥",
        _ => "",
    }
}

/// `c` as a capital, where that is one character.
fn upper(c: char) -> char {
    let mut u = c.to_uppercase();
    match (u.next(), u.next()) {
        (Some(x), None) => x,
        _ => c,
    }
}

/// Haptic feedback as a finger goes down on a key (the vibration motor: ms, percent), and how backspace repeats while held (milliseconds before the first repeat and between
/// repeats): the same on every keyboard the system shows (SystemUI's and the lock screen's).
pub const KEY_BUZZ: (u32, u8) = (12, 45);
pub const REPEAT_AFTER_MS: u64 = 400;
pub const REPEAT_EVERY_MS: u64 = 60;

/// How high the keys' part of a keyboard `w` wide is (four rows and the gaps).
pub fn keys_height(w: i32) -> i32 {
    let (kh, gap) = sizes(w);
    4 * kh + 5 * gap
}

/// How wide the keyboard is on a screen `w` x `h`: the screen's width, but on a wide screen three fifths of it, and never so wide that the keys take more than
/// 45 % of the screen's height (a short screen keeps room for what is typed into).
pub fn width_on(w: i32, h: i32) -> i32 {
    let mut kw = if h > w { w } else { w * 3 / 5 };
    while kw > 160 && keys_height(kw) > h * 45 / 100 {
        kw -= 4;
    }
    kw
}

/// The widest keyboard, no wider than `w`, whose keys fit in `h`.
pub fn width_within(w: i32, h: i32) -> i32 {
    let mut kw = w;
    while kw > 160 && keys_height(kw) > h {
        kw -= 4;
    }
    kw
}

fn sizes(w: i32) -> (i32, i32) {
    let gap = (w / 90).max(4);
    // (a key is 47/300 of the keyboard's width high: higher than wide ones look, for a thumb, and not so high that the keyboard looks stretched)
    (w * 47 / 300, gap)
}

/// How high the strip of suggested words over the keys is (`metallium_window::suggest`).
pub fn strip_height(w: i32) -> i32 {
    sizes(w).0 * 3 / 4
}

/// The keys of `layer` on a keyboard `w` wide (its own coordinates, from its top).
pub fn keys(layer: Layer, w: i32) -> Vec<(Rect, Key)> {
    let (kh, gap) = sizes(w);
    let row_y = |r: i32| gap + r * (kh + gap);
    if layer.kind == InputKind::Number {
        // four keys across, each a quarter
        let unit = (w - gap) / 4;
        let mut v = Vec::with_capacity(16);
        for (r, chars) in NUMBERS.iter().enumerate() {
            for (i, c) in chars.chars().enumerate() {
                v.push((Rect::new(gap + i as i32 * unit, row_y(r as i32), unit - gap, kh), Key::Char(c)));
            }
        }
        for (r, key) in [(1, Key::Space), (2, Key::Backspace), (3, Key::Enter)] {
            v.push((Rect::new(gap + 3 * unit, row_y(r), unit - gap, kh), key));
        }
        return v;
    }
    let rows = if layer.emoji { EMOJI } else if !layer.symbols { LAYOUTS[layer.lang as usize % LAYOUTS.len()].1 } else if layer.more { MORE } else { SYMBOLS };
    let unit = (w - gap) / 10; // a character key and the gap after it
    let kw = unit - gap;
    let mut v = Vec::with_capacity(36);
    // the first two rows (the emoji's three): characters, the second set in by half a key when it is shorter
    for (r, chars) in rows[..if layer.emoji { 3 } else { 2 }].iter().enumerate() {
        let n = chars.chars().count() as i32;
        let x0 = gap + (10 - n) * unit / 2;
        for (i, c) in chars.chars().enumerate() {
            v.push((Rect::new(x0 + i as i32 * unit, row_y(r as i32), kw, kh), Key::Char(c)));
        }
    }
    let (sym, enter) = (unit * 3 / 2 - gap, unit * 3 / 2 - gap);
    if layer.emoji {
        let y = row_y(3);
        v.push((Rect::new(gap, y, sym, kh), Key::Emoji(false)));
        v.push((Rect::new(2 * gap + sym, y, w - 4 * gap - sym - 2 * enter, kh), Key::Space));
        v.push((Rect::new(w - 2 * gap - 2 * enter, y, enter, kh), Key::Backspace));
        v.push((Rect::new(w - gap - enter, y, enter, kh), Key::Enter));
        return v;
    }
    // the third: shift (on the letters) or the other symbols page, its characters, backspace; the outer keys share what is left at the sides
    let n = rows[2].chars().count() as i32;
    let side = (w - 4 * gap - (n * unit - gap)) / 2;
    let y = row_y(2);
    v.push((Rect::new(gap, y, side, kh), if layer.symbols { Key::More(!layer.more) } else { Key::Shift }));
    for (i, c) in rows[2].chars().enumerate() {
        v.push((Rect::new(2 * gap + side + i as i32 * unit, y, kw, kh), Key::Char(c)));
    }
    v.push((Rect::new(w - gap - side, y, side, kh), Key::Backspace));
    // the fourth: the other layer, the layout (on the symbols, the emoji), ',' (an address: '@'), space, '.', enter
    let y = row_y(3);
    let mut x = gap;
    v.push((Rect::new(x, y, sym, kh), Key::Symbols(!layer.symbols)));
    x += sym + gap;
    if layer.extras {
        v.push((Rect::new(x, y, kw, kh), if layer.symbols { Key::Emoji(true) } else { Key::Lang }));
        x += unit;
    }
    v.push((Rect::new(x, y, kw, kh), Key::Char(if layer.kind == InputKind::Email && !layer.symbols { '@' } else { ',' })));
    x += unit;
    let space = w - gap - enter - gap - unit - x;
    v.push((Rect::new(x, y, space, kh), Key::Space));
    x += space + gap;
    v.push((Rect::new(x, y, kw, kh), Key::Char('.')));
    x += unit;
    v.push((Rect::new(x, y, w - gap - x, kh), Key::Enter));
    v
}

/// Where the choices of a held key are, on a keyboard `w` wide: a row over the key (on the top row, over the key itself), as near over it as fits.
fn choice_rects(key: Rect, n: usize, w: i32) -> Vec<Rect> {
    let (kh, gap) = sizes(w);
    let unit = (w - gap) / 10;
    let n = n as i32;
    let x = (key.x + key.w / 2 - n * unit / 2).clamp(0, (w - n * unit).max(0));
    let y = (key.y - kh - gap).max(0);
    (0..n).map(|i| Rect::new(x + i * unit, y, unit - gap / 2, kh)).collect()
}

/// The key at (x, y) (keyboard coordinates): the one under the finger, else the nearest in its row (a finger in a gap still types).
pub fn key_at(keys: &[(Rect, Key)], x: i32, y: i32) -> Option<usize> {
    if let Some(i) = keys.iter().position(|(r, _)| r.contains(x, y)) {
        return Some(i);
    }
    let dist = |r: &Rect| {
        let dx = if x < r.x { r.x - x } else if x >= r.right() { x - r.right() + 1 } else { 0 };
        let dy = if y < r.y { r.y - y } else if y >= r.bottom() { y - r.bottom() + 1 } else { 0 };
        dx * dx + dy * dy
    };
    let (i, d) = keys.iter().enumerate().map(|(i, (r, _))| (i, dist(r))).min_by_key(|k| k.1)?;
    let (_, gap) = sizes(keys.last().map(|k| k.0.right()).unwrap_or(0) + 8);
    (d <= gap * gap * 4).then_some(i)
}

/// What a key sends: the key codes (and modifiers) for the app, and the layer after it. A character in the wrong case for the layer is typed as the layer shows it.
pub fn press(layer: Layer, key: Key) -> (Option<(u32, u32)>, Layer) {
    match key {
        Key::Char(c) => {
            let c = if layer.shift && !layer.symbols { upper(c) } else { c };
            (keymap::key_of(c), Layer { shift: false, ..layer })
        }
        Key::Shift => (None, Layer { shift: !layer.shift, ..layer }),
        Key::Backspace => (Some((keymap::BACKSPACE, 0)), layer),
        Key::Space => (Some((keymap::SPACE, 0)), layer),
        Key::Enter => (Some((keymap::ENTER, 0)), layer),
        Key::Symbols(s) => (None, Layer { symbols: s, shift: false, more: false, emoji: false, ..layer }),
        Key::More(m) => (None, Layer { more: m, shift: false, ..layer }),
        Key::Lang => (None, Layer { lang: (layer.lang + 1) % LAYOUTS.len() as u8, shift: false, ..layer }),
        Key::Emoji(e) => (None, Layer { emoji: e, symbols: false, shift: false, more: false, ..layer }),
    }
}

/// What a finger did: the key to type now, whether to buzz, and whether the keyboard looks different.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Act {
    pub key: Option<Key>,
    pub buzz: bool,
    pub changed: bool,
}

/// A keyboard: which keys show, the fingers on them, and backspace repeating. The window it is in, when it shows and where a key goes are its owner's.
#[derive(Default)]
pub struct Pad {
    pub layer: Layer,
    /// Fingers on keys: (finger, key).
    down: Vec<(u8, usize)>,
    /// When backspace, held, deletes again, or a key with other choices shows them (milliseconds).
    repeat: Option<u64>,
    /// A held key's choices: the finger, the key, and which one it is on.
    choosing: Option<(u8, usize, usize)>,
    changed: bool,
}

impl Pad {
    /// No finger is on a key.
    pub fn idle(&self) -> bool {
        self.down.is_empty()
    }

    /// Whether a key waits to repeat ([`tick`](Self::tick) is wanted).
    pub fn repeating(&self) -> bool {
        self.repeat.is_some()
    }

    /// Every finger off (the keyboard went); the layer stays.
    pub fn release(&mut self) {
        self.down.clear();
        self.repeat = None;
        self.choosing = None;
    }

    /// Whether a held key's choices show (they may lie over what is above the keys).
    pub fn choosing(&self) -> bool {
        self.choosing.is_some()
    }

    /// Whether [`tick`](Self::tick) changed what shows (a held key's choices came up); asked once.
    pub fn take_changed(&mut self) -> bool {
        core::mem::take(&mut self.changed)
    }

    /// The choices of the key a finger holds.
    fn choices(&self, keys: &[(Rect, Key)], key: usize) -> &'static str {
        match keys.get(key).map(|k| k.1) {
            Some(Key::Char(c)) if self.layer.extras => variants(c),
            _ => "",
        }
    }

    /// A finger at (x, y) on `keys` (both in the keys' coordinates) at `now` milliseconds. A key types when its finger lifts on it; backspace as the finger goes
    /// down, and again while it stays.
    pub fn touch(&mut self, keys: &[(Rect, Key)], id: u8, phase: Phase, x: i32, y: i32, now: u64) -> Act {
        let at = key_at(keys, x, y);
        let mut act = Act::default();
        if let Some((_, key, on)) = self.choosing.filter(|c| c.0 == id) {
            // (the finger chooses by how far along it is, wherever it is up or down)
            let list = self.choices(keys, key);
            let width = keys.iter().map(|k| k.0.right()).max().unwrap_or(0) + 8;
            let rects = choice_rects(keys[key].0, list.chars().count(), width);
            let near = rects.iter().enumerate().min_by_key(|(_, r)| (r.x + r.w / 2 - x).abs()).map_or(on, |r| r.0);
            match phase {
                Phase::Move => {
                    act.changed = near != on;
                    self.choosing = Some((id, key, near));
                }
                Phase::Up | Phase::Cancel => {
                    act.key = list.chars().nth(near).filter(|_| phase == Phase::Up).map(Key::Char);
                    act.changed = true;
                    self.choosing = None;
                    self.down.retain(|d| d.0 != id);
                }
                _ => {}
            }
            return act;
        }
        match phase {
            Phase::Down => {
                self.down.retain(|d| d.0 != id);
                if let Some(i) = at {
                    self.down.push((id, i));
                    (act.buzz, act.changed) = (true, true);
                    if keys[i].1 == Key::Backspace {
                        act.key = Some(Key::Backspace);
                        self.repeat = Some(now + REPEAT_AFTER_MS);
                    } else if !self.choices(keys, i).is_empty() {
                        self.repeat = Some(now + REPEAT_AFTER_MS);
                    }
                }
            }
            Phase::Move => {
                if let (Some(d), Some(i)) = (self.down.iter_mut().find(|d| d.0 == id), at) {
                    if d.1 != i {
                        d.1 = i;
                        self.repeat = None;
                        act.changed = true;
                    }
                }
            }
            Phase::Up | Phase::Cancel => {
                if let Some(k) = self.down.iter().position(|d| d.0 == id) {
                    let (_, i) = self.down.remove(k);
                    act.key = keys.get(i).map(|k| k.1).filter(|&k| phase == Phase::Up && k != Key::Backspace);
                    self.repeat = None;
                    act.changed = true;
                }
            }
            Phase::Hover => {}
        }
        act
    }

    /// A key held: backspace types again when it is its time; a key with other choices shows them ([`take_changed`](Self::take_changed)).
    pub fn tick(&mut self, keys: &[(Rect, Key)], now: u64) -> Option<Key> {
        if now < self.repeat? {
            return None;
        }
        if self.down.iter().any(|d| keys.get(d.1).is_some_and(|k| k.1 == Key::Backspace)) {
            self.repeat = Some(now + REPEAT_EVERY_MS);
            return Some(Key::Backspace);
        }
        self.repeat = None;
        if let Some(&(id, key)) = self.down.iter().find(|d| !self.choices(keys, d.1).is_empty()) {
            self.choosing = Some((id, key, 0));
            self.changed = true;
        }
        None
    }

    /// `key` was typed: the key codes (and modifiers) it sends to an app, and the layer after it.
    pub fn press(&mut self, key: Key) -> Option<(u32, u32)> {
        let (sent, layer) = press(self.layer, key);
        self.layer = layer;
        sent
    }

    /// The keyboard drawn into `f`: `ground` black, and each key (`keys` in the window's coordinates) one of the toolkit's buttons, so that it looks as the
    /// system does: a key under a finger is what a pressed button is (lighter), an active shift grey.
    pub fn draw(&self, f: &mut ui::Frame, keys: &[(Rect, Key)], ground: Rect) {
        let pressed = |i: usize| self.down.iter().any(|d| d.1 == i);
        let shifted = |k: Key| k == Key::Shift && self.layer.shift;
        ui::fill_page(f.list(), ground, &[]);
        let ink = f.theme().ink;
        for (i, &(r, k)) in keys.iter().enumerate() {
            let tone = if shifted(k) {
                Tone::Accent
            } else if matches!(k, Key::Char(_) | Key::Space) && !self.layer.emoji {
                Tone::Control
            } else {
                Tone::Card
            };
            f.button(r, tone, "", pressed(i));
            let l = f.list();
            let (cx, cy) = (r.x + r.w / 2, r.y + r.h / 2);
            let s = r.h / 5;
            let lw = (r.h / 26).max(3);
            let mut line = |a: (i32, i32), b: (i32, i32)| {
                let _ = l.line((a.0 * 16, a.1 * 16), (b.0 * 16, b.1 * 16), lw * 16, ink, 255);
            };
            match k {
                Key::Char(ch) => {
                    let ch = if self.layer.shift && !self.layer.symbols { upper(ch) } else { ch };
                    let mut b = [0u8; 4];
                    label(f.list(), r, FaceId::Large, ink, ch.encode_utf8(&mut b));
                }
                Key::Space => {}
                Key::Lang => label(f.list(), r, FaceId::Caption, ink, LAYOUTS[self.layer.lang as usize % LAYOUTS.len()].0),
                Key::Emoji(true) => label(f.list(), r, FaceId::Large, ink, "🙂"),
                Key::Emoji(false) => label(f.list(), r, FaceId::Body, ink, "abcd"),
                Key::Symbols(true) => label(f.list(), r, FaceId::Body, ink, "&123"),
                Key::Symbols(false) => label(f.list(), r, FaceId::Body, ink, "abcd"),
                Key::More(true) => label(f.list(), r, FaceId::Body, ink, "1/2"),
                Key::More(false) => label(f.list(), r, FaceId::Body, ink, "2/2"),
                // (the typeface has no arrows: they are lines)
                Key::Shift => {
                    line((cx - s, cy), (cx, cy - s));
                    line((cx, cy - s), (cx + s, cy));
                    line((cx, cy - s), (cx, cy + s));
                }
                Key::Backspace => {
                    line((cx - s, cy), (cx + s, cy));
                    line((cx - s, cy), (cx - s / 2, cy - s / 2));
                    line((cx - s, cy), (cx - s / 2, cy + s / 2));
                }
                Key::Enter => {
                    line((cx + s, cy - s), (cx + s, cy + s / 2));
                    line((cx + s, cy + s / 2), (cx - s, cy + s / 2));
                    line((cx - s, cy + s / 2), (cx - s / 2, cy));
                    line((cx - s, cy + s / 2), (cx - s / 2, cy + s));
                }
            }
        }
        if let Some((_, key, on)) = self.choosing {
            let list = self.choices(keys, key);
            let width = keys.iter().map(|k| k.0.right()).max().unwrap_or(0) + 8;
            for (i, (r, ch)) in choice_rects(keys[key].0, list.chars().count(), width).into_iter().zip(list.chars()).enumerate() {
                f.button(r, if i == on { Tone::Accent } else { Tone::Control }, "", i == on);
                let mut b = [0u8; 4];
                let ch = if self.layer.shift { upper(ch) } else { ch };
                label(f.list(), r, FaceId::Large, ink, ch.encode_utf8(&mut b));
            }
        }
    }
}

fn label(l: &mut CommandList, r: Rect, face: FaceId, ink: u32, s: &str) {
    let b = ui::bounds(face, s);
    let _ = l.label(r.x + (r.w - b.w) / 2 - b.x, r.y + (r.h - b.h) / 2 - b.y, face, ink, 255, s);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keys_fill_the_keyboard_without_overlapping_and_every_one_is_reachable() {
        for w in [1080, 720, 400] {
            for layer in [Layer::default(), Layer { symbols: true, ..Layer::default() }, Layer { symbols: true, more: true, ..Layer::default() }] {
                let k = keys(layer, w);
                let n2 = if layer.symbols && !layer.more { 10 } else { 9 };
                assert_eq!(k.len(), 10 + n2 + 2 + 7 + 5);
                for (i, (a, _)) in k.iter().enumerate() {
                    assert!(a.x >= 0 && a.right() <= w && a.bottom() <= keys_height(w) && a.w > 0, "{w} {a:?}");
                    for (b, _) in &k[i + 1..] {
                        assert!(a.intersect(b).is_empty(), "{a:?} {b:?}");
                    }
                    // a finger on its middle finds it
                    assert_eq!(key_at(&k, a.x + a.w / 2, a.y + a.h / 2), Some(i));
                }
                // every character the layer shows can be typed
                for (_, key) in &k {
                    if let Key::Char(c) = key {
                        assert!(keymap::key_of(*c).is_some(), "{c}");
                    }
                }
            }
        }
        // a finger in the gap between two keys still types; far below the keys, nothing
        let k = keys(Layer::default(), 1080);
        let (q, w) = (k[0].0, k[1].0);
        assert!(matches!(key_at(&k, (q.right() + w.x) / 2, q.y + 10), Some(0 | 1)));
        assert_eq!(key_at(&k, 500, keys_height(1080) + 200), None);
        // a phone in portrait: the screen's width; a short wide screen: narrower, the keys under half its height
        assert_eq!(width_on(1080, 2340), 1080);
        let kw = width_on(1024, 768);
        assert!(kw <= 1024 * 3 / 5 && keys_height(kw) <= 768 * 45 / 100, "{kw}");
        assert!(keys_height(width_within(1024, 300)) <= 300);
    }

    #[test]
    fn keys_send_the_apps_key_codes_and_shift_makes_one_capital() {
        let l = Layer::default();
        let (sent, l) = press(l, Key::Char('a'));
        assert_eq!(sent, Some((30, 0)));
        let (sent, l) = press(l, Key::Shift);
        assert!(sent.is_none() && l.shift);
        let (sent, l) = press(l, Key::Char('a'));
        assert_eq!(sent, Some((30, keymap::SHIFT)), "a capital");
        assert!(!l.shift, "for one letter");
        let (_, l) = press(l, Key::Symbols(true));
        let (sent, l) = press(l, Key::Char('?'));
        assert_eq!(sent, Some((53, keymap::SHIFT)));
        assert!(l.symbols);
        assert_eq!(press(l, Key::Backspace).0, Some((keymap::BACKSPACE, 0)));
        assert_eq!(press(l, Key::Enter).0, Some((keymap::ENTER, 0)));
        assert_eq!(press(l, Key::Space).0, Some((keymap::SPACE, 0)));
        assert!(!press(l, Key::Symbols(false)).1.symbols);
    }

    #[test]
    fn a_finger_types_as_it_lifts_and_a_pressed_key_is_the_systems_button() {
        let k = keys(Layer::default(), 1080);
        let mid = |r: Rect| (r.x + r.w / 2, r.y + r.h / 2);
        let mut p = Pad::default();
        let (x, y) = mid(k[0].0);
        let a = p.touch(&k, 1, Phase::Down, x, y, 0);
        assert!(a.buzz && a.changed && a.key.is_none() && !p.idle());
        // over the wallpaper no key is Magic, not even the one under the finger: nothing is left open
        let mut f = ui::Frame::new((1080, 800), (0, 0), ui::Theme::default()).over_wallpaper();
        p.draw(&mut f, &k, Rect::new(0, 0, 1080, 800));
        assert!(f.holes().is_empty());
        assert_eq!(p.touch(&k, 1, Phase::Up, x, y, 10).key, Some(Key::Char('q')));
        assert!(p.idle());
        // backspace: at once, then again while held
        let back = k.iter().position(|k| k.1 == Key::Backspace).unwrap();
        let (x, y) = mid(k[back].0);
        assert_eq!(p.touch(&k, 2, Phase::Down, x, y, 100).key, Some(Key::Backspace));
        assert_eq!(p.tick(&k, 100 + REPEAT_AFTER_MS - 1), None);
        assert_eq!(p.tick(&k, 100 + REPEAT_AFTER_MS), Some(Key::Backspace));
        assert_eq!(p.touch(&k, 2, Phase::Up, x, y, 900).key, None);
        assert!(!p.repeating());
    }

    #[test]
    fn a_field_gets_the_keyboard_it_asks_for() {
        let numbers = keys(Layer { kind: InputKind::Number, ..Layer::default() }, 1080);
        assert_eq!(numbers.len(), 16);
        for c in "0123456789.,-".chars() {
            assert!(numbers.iter().any(|k| k.1 == Key::Char(c)), "{c}");
        }
        for (i, (a, _)) in numbers.iter().enumerate() {
            assert!(numbers[i + 1..].iter().all(|(b, _)| a.intersect(b).is_empty()));
            assert!(a.right() <= 1080 && a.bottom() <= keys_height(1080));
        }
        assert!(keys(Layer { kind: InputKind::Email, ..Layer::default() }, 1080).iter().any(|k| k.1 == Key::Char('@')));
        assert!(!keys(Layer::default(), 1080).iter().any(|k| matches!(k.1, Key::Lang | Key::Emoji(_))), "the lock screen's keyboard is as it was");
    }

    #[test]
    fn other_layouts_emoji_and_held_letters() {
        let l = Layer { extras: true, ..Layer::default() };
        let mut at = l;
        for (name, rows) in LAYOUTS {
            let k = keys(at, 1080);
            for c in rows.concat().chars() {
                assert!(k.iter().any(|k| k.1 == Key::Char(c)), "{name} {c}");
            }
            for (i, (a, _)) in k.iter().enumerate() {
                assert!(a.x >= 0 && a.right() <= 1080 && k[i + 1..].iter().all(|(b, _)| a.intersect(b).is_empty()), "{name} {a:?}");
            }
            at = press(at, Key::Lang).1;
        }
        assert_eq!(at, l, "round again");
        let e = keys(press(l, Key::Emoji(true)).1, 1080);
        assert_eq!(e.iter().filter(|k| matches!(k.1, Key::Char(_))).count(), 30);
        assert_eq!(press(l, Key::Char('é')).0, Some((keymap::CHAR | 'é' as u32, 0)));
        assert_eq!(keymap::char_of(keymap::CHAR | 'é' as u32, 0), Some('é'));
        // a letter held shows its accents; sliding chooses one, lifting types it
        let k = keys(l, 1080);
        let i = k.iter().position(|k| k.1 == Key::Char('e')).unwrap();
        let (x, y) = (k[i].0.x + k[i].0.w / 2, k[i].0.y + k[i].0.h / 2);
        let mut p = Pad { layer: l, ..Pad::default() };
        p.touch(&k, 1, Phase::Down, x, y, 0);
        assert_eq!(p.tick(&k, REPEAT_AFTER_MS), None);
        assert!(p.take_changed() && !p.take_changed());
        let choices = choice_rects(k[i].0, 5, 1080);
        p.touch(&k, 1, Phase::Move, choices[1].x + 5, y, 500);
        assert_eq!(p.touch(&k, 1, Phase::Up, choices[1].x + 5, y, 600).key, Some(Key::Char('é')));
        assert!(p.idle());
        // and let go soon, it is the letter itself
        p.touch(&k, 1, Phase::Down, x, y, 1000);
        assert_eq!(p.touch(&k, 1, Phase::Up, x, y, 1100).key, Some(Key::Char('e')));
    }

    #[test]
    fn the_three_layers_type_every_printable_character() {
        let mut typed: Vec<char> = Vec::new();
        for layer in [Layer::default(), Layer { shift: true, ..Layer::default() }, Layer { symbols: true, ..Layer::default() }, Layer { symbols: true, more: true, ..Layer::default() }] {
            for (_, k) in keys(layer, 1080) {
                if let Key::Char(c) = k {
                    typed.push(if layer.shift { c.to_ascii_uppercase() } else { c });
                }
            }
        }
        for c in ' '..='~' {
            assert!(c == ' ' || typed.contains(&c), "{c:?} cannot be typed");
        }
        // the page keys: letters -> symbols -> more -> symbols -> letters
        let l = press(Layer::default(), Key::Symbols(true)).1;
        let l = press(l, Key::More(true)).1;
        assert!(l.symbols && l.more);
        assert!(keys(l, 1080).iter().any(|k| k.1 == Key::More(false)));
        let l = press(l, Key::More(false)).1;
        assert!(l.symbols && !l.more);
        assert_eq!(press(press(l, Key::More(true)).1, Key::Symbols(false)).1, Layer::default());
    }
}
