#![no_std]
#![no_main]
// Calculator: the first app of the window service's programs, and the sample for apps on the screen (`metallium_window::os::app`). It shows the expression being typed, with ×
// and ÷ before + and −, and its result as it goes; `=` keeps the result to go on from. Back leaves the screen.
extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use metallium_draw::{CommandList, FaceId, Rect};
use metallium_programs::app::*;
use metallium_programs::*;
use metallium_window::os::app::{self, AppWindow, View};
use metallium_window::proto::Phase;
use metallium_window::ui::{self, Frame, Ink, Menu, Tone};

/// The most digits a number may have.
const MAX_DIGITS: usize = 15;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum K {
    Digit(u8),
    Dot,
    Op(u8),
    Clear,
    Del,
    Percent,
    Sign,
    Equals,
}

/// The keys, row by row.
const KEYS: [[K; 4]; 5] = [
    [K::Clear, K::Del, K::Percent, K::Op(b'/')],
    [K::Digit(7), K::Digit(8), K::Digit(9), K::Op(b'*')],
    [K::Digit(4), K::Digit(5), K::Digit(6), K::Op(b'-')],
    [K::Digit(1), K::Digit(2), K::Digit(3), K::Op(b'+')],
    [K::Sign, K::Digit(0), K::Dot, K::Equals],
];

#[derive(Clone, PartialEq, Debug)]
enum Tok {
    Num(String),
    Op(u8),
}

/// What is typed, and the arithmetic (no window here: the host tests use it).
#[derive(Default)]
struct Calc {
    toks: Vec<Tok>,
    /// `=` was the last key: a digit starts a new expression, an operator goes on from the result.
    done: bool,
    error: bool,
}

impl Calc {
    fn press(&mut self, k: K) {
        if self.error && k != K::Clear {
            self.toks.clear();
            self.error = false;
        }
        let done = core::mem::take(&mut self.done);
        match k {
            K::Digit(d) => {
                if done {
                    self.toks.clear();
                }
                match self.toks.last_mut() {
                    Some(Tok::Num(n)) if n.bytes().filter(u8::is_ascii_digit).count() < MAX_DIGITS => {
                        if n == "0" {
                            n.clear();
                        } else if n == "-0" {
                            n.truncate(1);
                        }
                        n.push((b'0' + d) as char);
                    }
                    Some(Tok::Num(_)) => {}
                    _ => self.toks.push(Tok::Num(String::from((b'0' + d) as char))),
                }
            }
            K::Dot => {
                if done {
                    self.toks.clear();
                }
                match self.toks.last_mut() {
                    Some(Tok::Num(n)) => {
                        if !n.contains('.') {
                            n.push('.');
                        }
                    }
                    _ => self.toks.push(Tok::Num(String::from("0."))),
                }
            }
            K::Op(o) => match self.toks.last_mut() {
                Some(Tok::Op(p)) => *p = o,
                Some(Tok::Num(_)) => self.toks.push(Tok::Op(o)),
                None => {}
            },
            K::Clear => {
                self.toks.clear();
                self.error = false;
            }
            K::Del => {
                if done {
                    self.toks.clear();
                }
                match self.toks.last_mut() {
                    Some(Tok::Num(n)) => {
                        n.pop();
                        if n.is_empty() || n == "-" {
                            self.toks.pop();
                        }
                    }
                    Some(Tok::Op(_)) => {
                        self.toks.pop();
                    }
                    None => {}
                }
            }
            K::Percent => {
                if let Some(Tok::Num(n)) = self.toks.last_mut() {
                    if let Some(v) = parse(n) {
                        *n = show(v / 100.0);
                    }
                }
            }
            K::Sign => {
                if let Some(Tok::Num(n)) = self.toks.last_mut() {
                    if let Some(rest) = n.strip_prefix('-') {
                        *n = String::from(rest);
                    } else {
                        n.insert(0, '-');
                    }
                }
            }
            K::Equals => match self.value() {
                Some(v) if self.toks.len() > 1 => {
                    self.toks = alloc::vec![Tok::Num(show(v))];
                    self.done = true;
                }
                None if !self.toks.is_empty() => self.error = true,
                _ => {}
            },
        }
    }

    /// The expression's value: × and ÷ first, then + and − from left to right (a trailing operator is left out). `None`: dividing by zero, or nothing to work out.
    fn value(&self) -> Option<f64> {
        let mut toks: &[Tok] = &self.toks;
        if let Some(Tok::Op(_)) = toks.last() {
            toks = &toks[..toks.len() - 1];
        }
        let mut terms: Vec<f64> = Vec::new();
        let mut signs: Vec<f64> = Vec::new();
        let mut cur: Option<f64> = None;
        let mut pending = b'+';
        for t in toks {
            match t {
                Tok::Num(n) => {
                    let v = parse(n)?;
                    cur = Some(match (cur, pending) {
                        (Some(c), b'*') => c * v,
                        (Some(c), b'/') => {
                            if v == 0.0 {
                                return None;
                            }
                            c / v
                        }
                        _ => v,
                    });
                }
                Tok::Op(o @ (b'+' | b'-')) => {
                    terms.push(cur.take()?);
                    signs.push(if *o == b'-' { -1.0 } else { 1.0 });
                    pending = b'+';
                }
                Tok::Op(o) => pending = *o,
            }
        }
        terms.push(cur?);
        let mut sum = terms[0];
        for (t, s) in terms[1..].iter().zip(signs) {
            sum += s * t;
        }
        sum.is_finite().then_some(sum)
    }

    /// The expression as shown (× ÷ − are drawn as shapes: here they are their ASCII stand-ins).
    fn text(&self) -> String {
        let mut s = String::new();
        for t in &self.toks {
            match t {
                Tok::Num(n) => s.push_str(n),
                Tok::Op(o) => {
                    s.push(' ');
                    s.push(*o as char);
                    s.push(' ');
                }
            }
        }
        s
    }
}

fn parse(n: &str) -> Option<f64> {
    let n = n.strip_suffix('.').unwrap_or(n);
    let (neg, n) = match n.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, n),
    };
    let (int, frac) = n.split_once('.').unwrap_or((n, ""));
    if int.is_empty() && frac.is_empty() {
        return None;
    }
    let mut v = 0.0f64;
    for c in int.bytes() {
        v = v * 10.0 + (c.checked_sub(b'0').filter(|d| *d < 10)? as f64);
    }
    let mut scale = 0.1;
    for c in frac.bytes() {
        v += scale * (c.checked_sub(b'0').filter(|d| *d < 10)? as f64);
        scale /= 10.0;
    }
    Some(if neg { -v } else { v })
}

/// A result as a person writes it: no exponent unless it is huge or tiny, at most ten decimals, no trailing zeros.
fn show(v: f64) -> String {
    let a = if v < 0.0 { -v } else { v };
    if a != 0.0 && !(1e-9..1e15).contains(&a) {
        return format!("{v:e}");
    }
    let mut s = format!("{v:.10}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if s == "-0" {
        s = String::from("0");
    }
    s
}

/// The window: the expression and its result at the top, the keys below.
struct CalcView {
    calc: Calc,
    /// Where each key was drawn last (row-major), to find the one a finger is on.
    keys: Vec<(Rect, K)>,
    pressed: Option<K>,
}

impl CalcView {
    fn key_at(&self, x: i32, y: i32) -> Option<K> {
        self.keys.iter().find(|(r, _)| r.contains(x, y)).map(|k| k.1)
    }
}

/// An operator as a shape (the typeface has no ×, ÷ or −), centred on `(cx, cy)`, `s` pixels across.
fn op_shape(l: &mut CommandList, op: u8, cx: i32, cy: i32, s: i32, color: u32, alpha: u32) {
    let t = (s / 9).max(2); // (the stroke)
    let bar = |l: &mut CommandList, w: i32, h: i32| ui::glyph_bar(l, Rect::new(cx - w / 2, cy - h / 2, w, h), color, alpha);
    match op {
        b'+' => {
            bar(l, s, t);
            bar(l, t, s);
        }
        b'-' => bar(l, s, t),
        b'/' => {
            bar(l, s, t);
            let d = t + t / 2;
            ui::glyph_dot(l, cx, cy - s / 3, d / 2, color, alpha);
            ui::glyph_dot(l, cx, cy + s / 3, d / 2, color, alpha);
        }
        b'*' => {
            // two bars at 45 degrees: each from one corner to the other, `k` either side of its middle line
            let (h, k) = (s * 35 / 100, (t * 7 / 20).max(1));
            for (dx, dy) in [(1, 1), (1, -1)] {
                let (a, b) = ((cx - h * dx, cy - h * dy), (cx + h * dx, cy + h * dy));
                let (px, py) = (dy * k, -dx * k);
                let pts = [(a.0 + px, a.1 + py), (a.0 - px, a.1 - py), (b.0 - px, b.1 - py), (b.0 + px, b.1 + py)];
                ui::polygon(l, &pts, color, alpha);
            }
        }
        _ => {}
    }
}

/// The backspace key's sign: a box with a point at its left, and an × in it (cut out: drawn in the key's colour, `under`).
fn del_shape(l: &mut CommandList, cx: i32, cy: i32, s: i32, ink: u32, under: u32) {
    let (w, h) = (s, s * 7 / 10);
    let pts = [(cx - w / 2, cy), (cx - w / 2 + h / 2, cy - h / 2), (cx + w / 2, cy - h / 2), (cx + w / 2, cy + h / 2), (cx - w / 2 + h / 2, cy + h / 2)];
    ui::polygon(l, &pts, ink, 255);
    op_shape(l, b'*', cx + w / 8, cy, h * 6 / 10, under, 255);
}

/// The key's colour in the system's look: digits are controls, the editing keys quieter, `=` the accent; the operators are controls with their sign in the accent.
fn tone(k: K) -> Tone {
    match k {
        K::Clear | K::Del | K::Percent | K::Sign => Tone::Card,
        K::Equals => Tone::Accent,
        _ => Tone::Control,
    }
}

impl View for CalcView {
    fn draw(&mut self, f: &mut Frame) {
        // (the system's look: the symbols in its accent and ink)
        let (accent, ink) = (f.theme().accent, f.theme().ink);
        let c = f.content();
        // the keys at the bottom of the content, as large as fit in its width and in three fifths of its height
        let gap = (c.w / 28).max(6);
        let key = ((c.w - 3 * gap) / 4).min((c.h * 62 / 100 - 4 * gap) / 5);
        let pad_w = 4 * key + 3 * gap;
        let (x0, y0) = (c.x + (c.w - pad_w) / 2, c.y + c.h - 5 * key - 4 * gap);
        let right = x0 + pad_w;
        // the expression and, below it, what it comes to (or the result itself after `=`)
        let expr = if self.calc.error {
            String::from("Can't divide by 0")
        } else if self.calc.toks.is_empty() {
            String::from("0")
        } else {
            self.calc.text()
        };
        let preview = if self.calc.done || self.calc.error || self.calc.toks.len() < 3 { String::new() } else { self.calc.value().map(show).unwrap_or_default() };
        // (the expression as big as the keys' labels, as Android's calculator; one too long for that in the big title face; what it comes to under it, smaller)
        let face = if ui::measure(FaceId::Display, &expr).0 <= pad_w { FaceId::Display } else { FaceId::Large };
        let (ew, eh) = ui::measure(face, &expr);
        let ph = ui::measure(FaceId::Large, "0").1;
        let ey = y0 - gap * 3 - eh - if preview.is_empty() { 0 } else { ph + gap };
        if self.calc.error {
            f.text_right(right, ey, face, Ink::Dim, &expr);
        } else {
            // (an operator is drawn as a shape where its stand-in letter would be)
            let mut x = right - ew;
            for (i, part) in expr.split(' ').enumerate() {
                if part.len() == 1 && matches!(part.as_bytes()[0], b'+' | b'-' | b'*' | b'/') && i % 2 == 1 {
                    let (pw, _) = ui::measure(face, " + ");
                    op_shape(f.list(), part.as_bytes()[0], x + pw / 2, ey + eh / 2, eh * 4 / 10, accent, 255);
                    x += pw;
                } else {
                    f.text(x, ey, face, Ink::Primary, part);
                    x += ui::measure(face, part).0;
                }
            }
        }
        if !preview.is_empty() {
            f.text_right(right, y0 - gap * 3 - ph, FaceId::Large, Ink::Dim, &preview);
        }
        // the keys
        self.keys.clear();
        for (r, row) in KEYS.iter().enumerate() {
            for (col, &k) in row.iter().enumerate() {
                let rect = Rect::new(x0 + col as i32 * (key + gap), y0 + r as i32 * (key + gap), key, key);
                self.keys.push((rect, k));
                let pressed = self.pressed == Some(k);
                let under = f.color(tone(k), pressed);
                let (cx, cy) = (rect.x + key / 2, rect.y + key / 2);
                match k {
                    K::Op(o) => {
                        f.tile(rect, tone(k), pressed);
                        op_shape(f.list(), o, cx, cy, key * 3 / 10, accent, 255);
                    }
                    K::Equals => {
                        f.tile(rect, tone(k), pressed);
                        let s = key * 3 / 10;
                        let t = (s / 9).max(2);
                        let l = f.list();
                        ui::glyph_bar(l, Rect::new(cx - s / 2, cy - s / 5 - t / 2, s, t), ink, 255);
                        ui::glyph_bar(l, Rect::new(cx - s / 2, cy + s / 5 - t / 2, s, t), ink, 255);
                    }
                    K::Del => {
                        f.tile(rect, tone(k), pressed);
                        del_shape(f.list(), cx, cy, key * 36 / 100, ink, under);
                    }
                    _ => {
                        let s = match k {
                            K::Digit(d) => format!("{d}"),
                            K::Dot => String::from("."),
                            K::Clear => String::from("C"),
                            K::Percent => String::from("%"),
                            K::Sign => String::from("+/-"),
                            _ => String::new(),
                        };
                        f.tile(rect, tone(k), pressed);
                        f.text_centered(rect, FaceId::Display, Ink::Primary, &s);
                    }
                }
            }
        }
    }

    fn pointer(&mut self, _id: u8, phase: Phase, x: i32, y: i32) -> bool {
        match phase {
            Phase::Down => {
                self.pressed = self.key_at(x, y);
                self.pressed.is_some()
            }
            Phase::Up => {
                let was = self.pressed.take();
                if let Some(k) = was.filter(|&k| self.key_at(x, y) == Some(k)) {
                    self.calc.press(k);
                }
                was.is_some()
            }
            Phase::Cancel => self.pressed.take().is_some(),
            _ => false,
        }
    }

    /// A finger held on the expression (not on a key): what can be done to it.
    fn context_menu(&mut self, x: i32, y: i32) -> Option<Menu> {
        if self.key_at(x, y).is_some() || self.keys.first().is_some_and(|(r, _)| y >= r.y) {
            return None;
        }
        let typed = !self.calc.toks.is_empty();
        Some(Menu::new(0).item_if("Clear all", typed || self.calc.error).item_if("Delete last", typed && !self.calc.done).item_if("Change sign", typed))
    }

    fn menu_chosen(&mut self, _tag: u32, item: usize) -> bool {
        let k = [K::Clear, K::Del, K::Sign][item.min(2)];
        self.calc.press(k);
        true
    }

    fn key(&mut self, code: u32, down: bool, mods: u32) -> bool {
        if !down {
            return false;
        }
        let shift = mods & 1 != 0;
        let k = match code {
            2..=10 if !shift => K::Digit((code - 1) as u8),
            11 if !shift => K::Digit(0),
            9 if shift => K::Op(b'*'),
            13 if shift => K::Op(b'+'),
            12 => K::Op(b'-'),
            53 => K::Op(b'/'),
            52 => K::Dot,
            14 => K::Del,
            1 => K::Clear,
            28 | 13 => K::Equals,
            6 if shift => K::Percent,
            _ => return false,
        };
        self.calc.press(k);
        true
    }
}

#[derive(Default)]
struct Calculator {
    win: Option<AppWindow>,
}

impl UIAbility for Calculator {
    fn on_create(&mut self, ctx: &AppContext) {
        println!("[calculator] started");
        self.win = Some(app::open(ctx, "Calculator", CalcView { calc: Calc::default(), keys: Vec::new(), pressed: None }));
    }
    fn on_foreground(&mut self, _ctx: &AppContext) {
        println!("[calculator] in front");
    }
    fn on_background(&mut self, _ctx: &AppContext) {
        println!("[calculator] left the screen");
    }
}

metallium_app!(Calculator);
