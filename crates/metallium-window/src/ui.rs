//! The MetalliumOS look, for apps (`metallium_window::ui`): what the shell's own screens are made of (the app drawer, the shade, the folders), so that an app looks as they do.
//!
//! The look is the system's, not the app's: the window service keeps it ([`Theme`], `op::THEME`; the default is MetalliumOS's design) and puts its glass under every app
//! window itself (the wallpaper, blurred and tinted, as under the drawer and the shade; an app cannot take it away). An app draws on it with a [`Frame`], which has the look
//! of the moment: text in a few strengths ([`Ink`]), rounded controls in the theme's colours ([`Tone`]), cards. When the look changes, the app is told (a CONFIGURE) and
//! draws again with the new one: no app has the design's values in its code. The bars of the shell lie over the window's top and bottom: [`Frame::safe`] is the rest, and
//! [`Frame::content`] that less the screens' side margin.
use metallium_draw::{CommandList, FaceId, Measure, Rect};
use metallium_draw_soft::SoftMeasure;
pub use metallium_window_proto::Theme;
use metallium_window_proto::ShadowSpec;

/// The shadow under a panel that floats (a folder, a menu): light from the top left.
pub fn panel_shadow() -> ShadowSpec {
    ShadowSpec { spread: 34, alpha: 56, dx: 22, dy: 28 }
}

/// How strong text is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ink {
    /// Titles, values, what the screen is about.
    Primary,
    /// Text under a title (a notification's body).
    Secondary,
    /// A hint, a label of a value, "Nothing new".
    Dim,
    /// What cannot be used now.
    Disabled,
}

impl Ink {
    /// Its strength in the look `t`.
    pub fn alpha(self, t: &Theme) -> u32 {
        t.ink_alpha[self as usize] as u32
    }
}

/// The colour of a control.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tone {
    /// At rest.
    Control,
    /// On, or the one action that matters most on a screen.
    Accent,
    /// Quieter than a control (a card, a secondary action).
    Card,
}

impl Tone {
    /// Its colour in the look `t`.
    pub fn color(self, t: &Theme) -> u32 {
        match self {
            Tone::Control => t.control,
            Tone::Accent => t.accent,
            Tone::Card => t.card,
        }
    }
}

/// `t` (of 255) of `b` over `a`.
pub fn mix(a: u32, b: u32, t: u32) -> u32 {
    let ch = |s: u32| (((a >> s) & 0xFF) * (255 - t.min(255)) + ((b >> s) & 0xFF) * t.min(255)) / 255 << s;
    ch(16) | ch(8) | ch(0)
}

/// A filled polygon with its corners in whole pixels (the list keeps polygons in sixteenths of a pixel, for smooth edges). Polygons are glyph shapes: see [`glyph_dot`].
pub fn polygon(l: &mut CommandList, px: &[(i32, i32)], color: u32, alpha: u32) {
    let mut pts = alloc::vec::Vec::with_capacity(px.len());
    pts.extend(px.iter().map(|&(x, y)| (x * 16, y * 16)));
    let _ = l.poly(&pts, color, alpha);
}

/// A circle's points every 22.5 degrees, from the right going down (thousandths).
const CIRCLE: [(i32, i32); 16] = [(1000, 0), (924, 383), (707, 707), (383, 924), (0, 1000), (-383, 924), (-707, 707), (-924, 383), (-1000, 0), (-924, -383), (-707, -707), (-383, -924), (0, -1000), (383, -924), (707, -707), (924, -383)];

/// A glyph's dot: a disc of radius `r` (pixels) at (cx, cy). Glyph shapes (the symbols the typeface lacks: ×, ÷, −, ⌫) are polygons: the window service treats them as
/// text (a recents card fades them with the text).
pub fn glyph_dot(l: &mut CommandList, cx: i32, cy: i32, r: i32, color: u32, alpha: u32) {
    let pts: alloc::vec::Vec<(i32, i32)> = CIRCLE.iter().map(|&(c, s)| (cx * 16 + c * r * 16 / 1000, cy * 16 + s * r * 16 / 1000)).collect();
    let _ = l.poly(&pts, color, alpha);
}

/// A glyph's stroke: a bar with round ends filling `r` (along its longer side), as a polygon (see [`glyph_dot`]).
pub fn glyph_bar(l: &mut CommandList, r: Rect, color: u32, alpha: u32) {
    let flat = r.w >= r.h;
    let rad = r.w.min(r.h) * 8; // (half the short side, in sixteenths)
    let (cx, cy) = (r.x * 16 + r.w * 8, r.y * 16 + r.h * 8);
    let half = if flat { r.w * 8 - rad } else { r.h * 8 - rad };
    // the two round ends: one centre `half` before the middle, one after; each end is the half circle facing away from the other
    let (a, b) = if flat { ((cx - half, cy), (cx + half, cy)) } else { ((cx, cy - half), (cx, cy + half)) };
    let start = if flat { 4 } else { 8 };
    let mut pts = alloc::vec::Vec::with_capacity(18);
    for k in 0..=8 {
        let (c, s) = CIRCLE[(start + k) % 16];
        pts.push((a.0 + c * rad / 1000, a.1 + s * rad / 1000));
    }
    for k in 0..=8 {
        let (c, s) = CIRCLE[(start + 8 + k) % 16];
        pts.push((b.0 + c * rad / 1000, b.1 + s * rad / 1000));
    }
    let _ = l.poly(&pts, color, alpha);
}

/// How wide and high `s` is in `face` (what a label of it covers).
pub fn measure(face: FaceId, s: &str) -> (i32, i32) {
    let b = SoftMeasure.label_bounds(face, 0, 0, s);
    (b.w, b.h)
}

/// What an app draws for one picture of its window: its size, where the shell's bars are, the system's look, and the drawing.
pub struct Frame {
    list: CommandList,
    size: (i32, i32),
    insets: (i32, i32),
    theme: Theme,
}

impl Frame {
    /// A frame for a window of `size` with the shell's bars over its top and bottom (`insets`), in the look `theme` (the window service's: `os::app` gives it).
    pub fn new(size: (u32, u32), insets: (u32, u32), theme: Theme) -> Frame {
        Frame { list: CommandList::new(), size: (size.0 as i32, size.1 as i32), insets: (insets.0 as i32, insets.1 as i32), theme }
    }

    /// The system's look this frame is drawn in: for colours of shapes the toolkit has no call for (`ink`, `accent`, ...).
    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// A tone's colour, lighter while `pressed` (as [`tile`](Self::tile) draws it).
    pub fn color(&self, tone: Tone, pressed: bool) -> u32 {
        let c = tone.color(&self.theme);
        if pressed { mix(c, 0xFFFFFF, self.theme.pressed as u32) } else { c }
    }

    /// The window's size.
    pub fn size(&self) -> (i32, i32) {
        self.size
    }

    /// The whole window (its own coordinates).
    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.size.0, self.size.1)
    }

    /// The window less the shell's bars: where touches are the app's.
    pub fn safe(&self) -> Rect {
        let (w, h) = self.size;
        Rect::new(0, self.insets.0, w, (h - self.insets.0 - self.insets.1).max(0))
    }

    /// The side margin of the shell's screens (the drawer's).
    pub fn margin(&self) -> i32 {
        self.size.0.min(self.size.1) / 22
    }

    /// Where an app's content goes: the safe part less the margin all round.
    pub fn content(&self) -> Rect {
        let (s, m) = (self.safe(), self.margin());
        Rect::new(s.x + m, s.y + m, (s.w - 2 * m).max(0), (s.h - 2 * m).max(0))
    }

    /// A screen's title, at the top of `content` as the drawer's "Apps" is; returns where the content under it starts.
    pub fn title(&mut self, s: &str) -> i32 {
        let c = self.content();
        let (_, h) = measure(FaceId::Display, s);
        let _ = self.list.label(c.x, c.y, FaceId::Display, self.theme.ink, Ink::Primary.alpha(&self.theme), s);
        c.y + h + self.margin()
    }

    /// Text with its top left at (x, y).
    pub fn text(&mut self, x: i32, y: i32, face: FaceId, ink: Ink, s: &str) {
        let _ = self.list.label(x, y, face, self.theme.ink, ink.alpha(&self.theme), s);
    }

    /// Text with its top right at (right, y).
    pub fn text_right(&mut self, right: i32, y: i32, face: FaceId, ink: Ink, s: &str) {
        let (w, _) = measure(face, s);
        self.text(right - w, y, face, ink, s);
    }

    /// Text in the middle of `r`.
    pub fn text_centered(&mut self, r: Rect, face: FaceId, ink: Ink, s: &str) {
        let b = SoftMeasure.label_bounds(face, 0, 0, s);
        let _ = self.list.label(r.x + (r.w - b.w) / 2 - b.x, r.y + (r.h - b.h) / 2 - b.y, face, self.theme.ink, ink.alpha(&self.theme), s);
    }

    /// A control's body: rounded as the shade's tiles are (a third of its height), lighter while `pressed`.
    pub fn tile(&mut self, r: Rect, tone: Tone, pressed: bool) {
        let c = self.color(tone, pressed);
        let _ = self.list.fill_round(r, r.w.min(r.h) / 3, c, 255);
    }

    /// A button: a tile with `label` in its middle.
    pub fn button(&mut self, r: Rect, tone: Tone, label: &str, pressed: bool) {
        self.tile(r, tone, pressed);
        let face = if r.h >= 120 { FaceId::Large } else { FaceId::Title };
        self.text_centered(r, face, Ink::Primary, label);
    }

    /// A card (a group of things, a notification).
    pub fn card(&mut self, r: Rect) {
        let _ = self.list.fill_round(r, self.theme.card_radius as i32, self.theme.card, 255);
    }

    /// The drawing itself, for shapes the toolkit has no call for (in the [`theme`](Self::theme)'s colours).
    pub fn list(&mut self) -> &mut CommandList {
        &mut self.list
    }

    /// The finished drawing.
    pub fn into_list(self) -> CommandList {
        self.list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_area_and_content_keep_clear_of_the_bars() {
        let f = Frame::new((1080, 2340), (120, 60), Theme::default());
        assert_eq!(f.bounds(), Rect::new(0, 0, 1080, 2340));
        assert_eq!(f.safe(), Rect::new(0, 120, 1080, 2160));
        let (c, m) = (f.content(), f.margin());
        assert_eq!((c.x, c.y, c.x + c.w + m, c.y + c.h + m), (m, 120 + m, 1080, 2340 - 60));
        // (no bars: the whole window)
        assert_eq!(Frame::new((100, 200), (0, 0), Theme::default()).safe(), Rect::new(0, 0, 100, 200));
    }

    #[test]
    fn glyph_shapes_are_round_and_filled() {
        let mut l = CommandList::new();
        glyph_bar(&mut l, Rect::new(10, 10, 60, 12), 0xFFFFFF, 255); // across
        glyph_bar(&mut l, Rect::new(100, 10, 12, 60), 0xFFFFFF, 255); // down
        glyph_dot(&mut l, 150, 40, 10, 0xFFFFFF, 255);
        let (w, h) = (200, 100);
        let mut buf = alloc::vec![0u32; (w * h) as usize];
        let mut c = metallium_gfx::Canvas::new(&mut buf, w, h, w);
        metallium_draw_soft::render(&l, &metallium_draw::NoImages, &mut c);
        let px = |x: i32, y: i32| buf[(y * w + x) as usize] & 0xFF;
        // filled in the middle and at the ends' centres; the corners of their boxes are outside the round ends; nothing past them
        for (x, y) in [(40, 16), (12, 16), (68, 16), (106, 40), (106, 12), (106, 68), (150, 40), (150, 32)] {
            assert_eq!(px(x, y), 0xFF, "filled at ({x}, {y})");
        }
        for (x, y) in [(10, 10), (69, 21), (100, 10), (111, 69), (141, 31), (40, 8), (40, 24), (98, 40), (161, 40)] {
            assert_eq!(px(x, y), 0, "empty at ({x}, {y})");
        }
    }

    #[test]
    fn the_default_look_is_the_shells_and_a_frame_draws_in_the_look_it_is_given() {
        let t = Theme::default();
        let g = t.glass(0);
        assert_eq!((g.blur, g.tint, g.tint_alpha, g.edge, g.radius), (28, 0x0B1020, 70, 1, 0));
        assert_eq!(t.glass(999).radius, 255);
        assert_eq!((Tone::Control.color(&t), Tone::Accent.color(&t), Tone::Card.color(&t)), (0x3B4660, 0x2EC4B6, 0x2E3850));
        assert_eq!(mix(0x000000, 0xFFFFFF, 255), 0xFFFFFF);
        assert_eq!(mix(0x3B4660, 0xFFFFFF, 0), 0x3B4660);
        assert!(Ink::Primary.alpha(&t) > Ink::Secondary.alpha(&t) && Ink::Secondary.alpha(&t) > Ink::Dim.alpha(&t) && Ink::Dim.alpha(&t) > Ink::Disabled.alpha(&t));
        // another look: the same calls draw in its colours
        let orange = Theme { accent: 0xFF8800, ink: 0x101010, ..t };
        let mut f = Frame::new((400, 400), (0, 0), orange);
        f.tile(Rect::new(0, 0, 90, 90), Tone::Accent, false);
        f.text(10, 200, FaceId::Title, Ink::Dim, "a");
        let l = f.into_list();
        assert!(matches!(l.commands()[0], metallium_draw::Cmd::FillRound { color: 0xFF8800, .. }));
        assert!(matches!(l.commands()[1], metallium_draw::Cmd::Label { color: 0x101010, alpha: 170, .. }));
        let mut l = CommandList::new();
        polygon(&mut l, &[(1, 2), (3, 4), (5, 2)], 0xFFFFFF, 255);
        assert!(!l.is_empty());
        let mut f = Frame::new((400, 400), (0, 0), t);
        f.button(Rect::new(10, 10, 150, 150), Tone::Accent, "=", true);
        assert!(!f.into_list().is_empty());
    }
}
