//! An application's main window (`metallium_window::os::app`): the app says what to draw and what a touch, a key or back does; the window, its size, when it shows and the
//! event loop are taken care of.
//!
//! ```text
//! impl UIAbility for Calculator {
//!     fn on_create(&mut self, ctx: &AppContext) {
//!         self.win = Some(app::open(ctx, "Calculator", CalcView::default()));
//!     }
//! }
//! ```
//!
//! The window is the app's (`Kind::App`): the whole screen, glass (the wallpaper blurred, as under the drawer and the shade: the window service puts it there; [`crate::ui`]),
//! with the shell's bars over its top and bottom. The view draws on it with a [`Frame`] in the system's look (read from the window service, and again when it changes), and
//! keeps what matters inside [`Frame::safe`]. The program manager decides when the app is in front, and only then does the window show; the view is
//! drawn when the window first shows, when its size changes, after a touch or a key the view says changed it, and when the app asks ([`AppWindow::invalidate`]), and never while
//! it is hidden. Back (the gesture bar's edge swipe) goes to [`View::back`] first: a view that has somewhere to go back to inside the app returns true; otherwise the app leaves the
//! screen (`move_to_background`) and the home screen, or the app before, shows.
//!
//! Context menus: a finger held still on the window for half a second asks the view for one ([`View::context_menu`]); the app can also open one itself
//! ([`AppWindow::show_menu`], for a "more" button). The menu ([`ui::Menu`]) is the system's: glass in the system's look, growing out of the finger and fading in, shrinking
//! and fading back out when it closes. A tap on an item closes it and tells the view ([`View::menu_chosen`]); a tap anywhere else, back, or Escape closes it and does
//! nothing else (that tap does not reach the view).
//!
//! Gestures: a pull down, from a part that is at its top, refreshes the app ([`View::refresh`]; the page follows the finger a way and springs back, as a part that scrolls does) with the system's bar at the top showing how far it has come. A quick
//! swipe left or right is the view's if it wants it ([`View::swipe`]).
//!
//! Text: a view draws its [`ui::TextField`]s with [`Frame::text_field`] and gives them its taps and keys. While one is being typed in, the system's keyboard is up
//! (the window service is told after each drawing), the window's bottom inset grows to the keyboard's height ([`Frame::safe`] is above it), and the keyboard's keys
//! come as [`View::key`], as a hardware keyboard's do. Back while typing ends the typing (the view gets Escape) instead of leaving.
use super::{connect, Windows};
use crate::gesture;
use crate::pieces::{self, Part};
pub use crate::gesture::Swipe;
use crate::ui::{self, Frame, Menu, Theme};
pub use crate::dialog::{Dialog, Sheet};
use crate::dialog;
use crate::dropdown::{self, Dropdown};
use crate::lang::tr;
pub use crate::pick::{Pick, Picked};
use crate::pick::{Outcome, Picker};
use crate::Window;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use metallium_draw::Rect;
use metallium_programs::app::AppContext;
use metallium_programs::{async_rt, ticks};
use metallium_window_proto::{Event, Kind, Phase};

/// What an app shows in its main window.
pub trait View {
    /// Draw everything into `frame` (it is empty, over the window's glass; coordinates are the window's own).
    fn draw(&mut self, frame: &mut Frame);
    /// A finger (or the mouse, `id` 0) in the window's own coordinates. True: the view changed, draw it again. A finger held for a context menu ends with `Phase::Cancel`.
    fn pointer(&mut self, _id: u8, _phase: Phase, _x: i32, _y: i32) -> bool {
        false
    }
    /// A key (Linux key codes). True: draw again.
    fn key(&mut self, _code: u32, _down: bool, _mods: u32) -> bool {
        false
    }
    /// The user went back. True: the view went back inside the app (it is drawn again); false: the app leaves the screen.
    fn back(&mut self) -> bool {
        false
    }
    /// The user pulled down: load again what the view shows. It is drawn again after. A view with nothing to load leaves this as it is.
    fn refresh(&mut self) {}
    /// Whether a pull down refreshes. False: a view that uses downward drags for something of its own (a drawing, a game).
    fn can_refresh(&self) -> bool {
        true
    }
    /// A quick swipe left or right that started at (x, y). True: the view used it (it is drawn again, and the finger's touch ends with `Phase::Cancel`); false: the
    /// touch is an ordinary one (a slider under the finger, say).
    fn swipe(&mut self, _dir: Swipe, _x: i32, _y: i32) -> bool {
        false
    }
    /// A finger held still at (x, y): the menu for what is there, if it has one.
    fn context_menu(&mut self, _x: i32, _y: i32) -> Option<Menu> {
        None
    }
    /// Item `item` of the menu `tag` was chosen. True: draw again.
    fn menu_chosen(&mut self, _tag: u32, _item: usize) -> bool {
        false
    }
    /// The dialog `tag` ([`AppWindow::dialog`]) was answered: `ok` true for the button that says yes; false for the other, and for back.
    fn answered(&mut self, _tag: u32, _ok: bool) {}
    /// Row `item` of the sheet `tag` ([`AppWindow::sheet`]) was chosen. It is gone and the view is drawn again.
    fn sheet_chosen(&mut self, _tag: u32, _item: usize) {}
    /// A finger held still at (x, y), before any menu: true, the view used it (it starts choosing several things, say): the finger's touch ends with
    /// `Phase::Cancel` and the view is drawn again.
    fn long_press(&mut self, _x: i32, _y: i32) -> bool {
        false
    }
    /// The user chose in the picker `tag` ([`AppWindow::pick`]). It is gone and the view is drawn again. (Cancelled, nothing is said.)
    fn picked(&mut self, _tag: u32, _value: Picked) {}
    /// Something of the view moves on its own at tick `now` (a list scrolling after a flick: [`ui::Scroll::moving`]): it is drawn again every tick while it does.
    fn animating(&self, _now: u64) -> bool {
        false
    }
}

/// The context menu of a text field (a long press on it): cut or copy what is selected (all of it when nothing is), paste at the cursor, select all, clear.
/// `tag` is the view's own name for it; when the item is chosen the view passes it to [`field_menu_chosen`]. A password is neither cut nor copied.
pub fn field_menu(tag: u32, field: &ui::TextField) -> Menu {
    let pasteable = metallium_programs::shared::clipboard::get().ok().flatten().is_some();
    let some = !field.text().is_empty();
    let open = some && field.kind() != ui::InputKind::Password;
    Menu::new(tag).item_if(tr("Cut"), open).item_if(tr("Copy"), open).item_if(tr("Paste"), pasteable).item_if(tr("Select all"), some).item_if(tr("Clear"), some)
}

/// Carry out item `item` of a [`field_menu`] on `field`. True: the field changed (draw again).
pub fn field_menu_chosen(field: &mut ui::TextField, item: usize) -> bool {
    use metallium_programs::shared::clipboard;
    match item {
        0 | 1 => {
            let text = if field.selection().is_some() { field.selected_text() } else { field.text() };
            let _ = clipboard::set(text);
            if item == 0 {
                if !field.delete_selection() {
                    field.clear();
                }
                return true;
            }
            false
        }
        2 => {
            if let Ok(Some(t)) = clipboard::get() {
                field.insert_str(&t);
                return true;
            }
            false
        }
        3 => {
            field.select_all();
            true
        }
        _ => {
            field.clear();
            true
        }
    }
}

/// The app's handle on its main window (cheap to clone, for the ability's callbacks).
#[derive(Clone)]
pub struct AppWindow {
    dirty: Rc<Cell<bool>>,
    shown: Rc<Cell<bool>>,
    in_card: Rc<Cell<bool>>,
    menu: Rc<RefCell<Option<((i32, i32), Menu)>>>,
    win: Rc<Cell<Option<Window>>>,
    /// Full screen wanted, and what the window service was last told.
    full: Rc<Cell<(bool, bool)>>,
    /// The way the next picture moves in (a `TRANSITION_*`, 0 none).
    way: Rc<Cell<u64>>,
    /// The connection, once there is one.
    sys: Rc<Cell<Option<Windows>>>,
    /// A picker asked for.
    asked_pick: Rc<RefCell<Option<(u32, Pick)>>>,
    /// A dialog or a sheet asked for.
    asked_dialog: Rc<RefCell<Option<(u32, Modal)>>>,
    /// A short notice asked for.
    asked_notice: Rc<RefCell<Option<String>>>,
}

/// What lies over the page until it is answered.
enum Modal {
    Dialog(Dialog),
    Sheet(Sheet),
}

impl Modal {
    /// What is at (x, y): a dialog's button (1 the one that says yes, 0 the other) or a sheet's row.
    fn at(&self, size: (i32, i32), insets: (i32, i32), x: i32, y: i32) -> Option<usize> {
        match self {
            Modal::Dialog(d) => d.button_at(size, insets, x, y).map(usize::from),
            Modal::Sheet(s) => s.item_at(size, insets, x, y),
        }
    }
    /// Where its panel lies once it is there: its window.
    fn panel(&self, size: (i32, i32), insets: (i32, i32)) -> Rect {
        match self {
            Modal::Dialog(d) => d.layout(size, insets).panel,
            Modal::Sheet(s) => s.layout(size, insets).0,
        }
    }
    fn list(&self, theme: &ui::Theme, size: (i32, i32), insets: (i32, i32), pressed: Option<usize>) -> metallium_draw::CommandList {
        match self {
            Modal::Dialog(d) => d.list(theme, size, insets, pressed.map(|p| p == 1)),
            Modal::Sheet(s) => s.list(theme, size, insets, pressed),
        }
    }
}

/// How a new page comes in ([`AppWindow::transition`]). The window service moves it: a view draws its pages as ever and writes no animation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Transition {
    /// A page opened: from the right.
    Forward,
    /// Back to the page before: from the left. (What [`View::back`] returning true does by itself.)
    Back,
    /// A dialog, or something brought up over the page: from below.
    Rise,
    /// A page brought up from outside the app (no page of its own to move on from): it fades in, rising a little.
    Fade,
}

impl AppWindow {
    /// The window itself, once it is made (for a request that names one of the caller's windows, as `Windows::add_user` does).
    pub fn window(&self) -> Option<Window> {
        self.win.get()
    }
    /// The view shows another page now: it is drawn again and moves in. Call it where the view changes its page (`back` needs no call).
    /// Ask the user for one thing: a date, a time, one of a list (a dropdown's) or a colour. The toolkit shows the picker over the app's page and tells the
    /// view the answer ([`View::picked`], with `tag`, the view's own name for it). Back or Cancel: nothing is told.
    pub fn pick(&self, tag: u32, what: Pick) {
        *self.asked_pick.borrow_mut() = Some((tag, what));
    }

    /// Show a dialog box over the app's page; the view is told the answer ([`View::answered`], with `tag`). The page is not drawn again until it is gone.
    pub fn dialog(&self, tag: u32, dialog: Dialog) {
        *self.asked_dialog.borrow_mut() = Some((tag, Modal::Dialog(dialog)));
    }
    /// Slide a panel of things to do up from the bottom; the one chosen comes back as [`View::sheet_chosen`] with `tag`.
    pub fn sheet(&self, tag: u32, sheet: Sheet) {
        *self.asked_dialog.borrow_mut() = Some((tag, Modal::Sheet(sheet)));
        self.dirty.set(true);
    }
    /// Say something short at the bottom of the app for a few seconds ("Saved"). Nothing is to be answered.
    pub fn notice(&self, text: &str) {
        *self.asked_notice.borrow_mut() = Some(String::from(text));
        self.dirty.set(true);
    }

    pub fn transition(&self, how: Transition) {
        use metallium_window_proto::op;
        self.way.set(match how {
            Transition::Forward => op::TRANSITION_FORWARD,
            Transition::Back => op::TRANSITION_BACK,
            Transition::Rise => op::TRANSITION_RISE,
            Transition::Fade => op::TRANSITION_FADE,
        });
        self.dirty.set(true);
    }
    /// The page on screen is out of date, and the view is about to draw another that fades in (something asked for from outside the app): the window service shows
    /// nothing of the window until that picture is there, so the old page is not seen first. Told at once, not with the next picture.
    pub fn hold_for_fade(&self) {
        if let (Some(s), Some(w)) = (self.sys.get(), self.win.get()) {
            let _ = s.transition(w, metallium_window_proto::op::TRANSITION_FADE);
        }
        self.transition(Transition::Fade);
    }
    /// Draw the view again (soon: at the next turn of the window's loop, and only while it shows).
    pub fn invalidate(&self) {
        self.dirty.set(true);
    }
    /// Whether the window shows now (the app is in front).
    pub fn is_shown(&self) -> bool {
        self.shown.get()
    }
    /// Whether the window shows only as a card in recents (shown, but small and not in use: a live picture can stop meanwhile).
    pub fn is_in_card(&self) -> bool {
        self.in_card.get()
    }
    /// Ask for the whole screen (`true`) or the usual bars (`false`). Opt-in, for games, videos, photos: while the app is in front the status bar and the navigation bar
    /// hide, and the view's [`ui::Frame::safe`] is the whole screen; a swipe in from the top or the bottom edge shows the bars over the app for a few seconds.
    pub fn set_fullscreen(&self, on: bool) {
        let (_, sent) = self.full.get();
        self.full.set((on, sent));
        self.dirty.set(true);
    }
    /// A surface for the window (`size` pixels: a camera's viewfinder, a video, a game's frames), once the window is made: see [`super::Surface`]. The view leaves the
    /// place it is shown at see-through.
    pub fn surface(&self, size: (u32, u32)) -> Option<super::Surface> {
        let w = self.win.get()?;
        super::connect()?.surface(w, size).ok()
    }
    /// Whether the app asked for the whole screen ([`set_fullscreen`](Self::set_fullscreen)).
    pub fn is_fullscreen(&self) -> bool {
        self.full.get().0
    }
    /// Open `menu` as if a finger were held at `at` (window coordinates; a "more" button's middle, say). One menu at a time: another one open is closed.
    pub fn show_menu(&self, at: (i32, i32), menu: Menu) {
        *self.menu.borrow_mut() = Some((at, menu));
    }
}

/// Open the app's main window with `view` in it. The window and its loop run as a task of the application's executor, from now until the application ends; without the window
/// service (no `permission = display`, or it is not up yet) it keeps trying, every 300 ms.
pub fn open<V: View + 'static>(ctx: &AppContext, title: &str, view: V) -> AppWindow {
    let handle = AppWindow { dirty: Rc::new(Cell::new(true)), shown: Rc::new(Cell::new(false)), in_card: Rc::new(Cell::new(false)), menu: Rc::new(RefCell::new(None)), win: Rc::new(Cell::new(None)), full: Rc::new(Cell::new((false, false))), way: Rc::new(Cell::new(0)), sys: Rc::new(Cell::new(None)), asked_pick: Rc::new(RefCell::new(None)), asked_dialog: Rc::new(RefCell::new(None)), asked_notice: Rc::new(RefCell::new(None)) };
    let h = handle.clone();
    let title = String::from(title);
    ctx.spawn(async move { run(h, title, view).await });
    handle
}

/// How long a finger is held still for a context menu, how far it may wander meanwhile, and how long a menu takes to open and to close (ticks of 10 ms).
const HOLD_TICKS: u64 = 50;
/// The least time between two steps of something that moves over the page (ms): under the screen's 16.7, over nothing.
const STEP_MS: u128 = 8;
const HOLD_SLOP: i32 = 24;
const OPEN_TICKS: u64 = 24;
const CLOSE_TICKS: u64 = 18;
/// How long a dialog or a sheet takes to come and to go, and a dropdown to unroll and roll up (ticks).
const CARD_IN_TICKS: u64 = 15;
const CARD_OUT_TICKS: u64 = 10;
const DROP_IN_TICKS: u64 = 12;
const DROP_OUT_TICKS: u64 = 8;
/// A dialog comes from this far beyond its place (percent of its height), fading in, as the system's cards do.
const CARD_RISE_PCT: i32 = 33;
/// How long a short notice is there.
const NOTICE_TICKS: u64 = 250;

/// A finger down that may turn out to be a gesture: its id, where and when it went down, and whether a pull down from there refreshes.
struct Gesture {
    id: u8,
    x: i32,
    y: i32,
    t0: u64,
    pull: bool,
    /// The page has moved under it: the touch is the pull's, no longer the view's.
    taken: bool,
}

/// How much of a finger's way down the page follows (of 1000), and how long it takes to spring back (ticks of 10 ms): as a part that scrolls does at its ends.
const GIVE: i32 = 400;
const SPRING_TICKS: u64 = 22;


/// The refresh bar's height, and how long it stays after the finger lets go (ticks).
const BAR_H: u32 = 20;
const BAR_TICKS: u64 = 40;

/// An open (or opening, or closing) menu.
struct OpenMenu {
    menu: Menu,
    win: Window,
    /// Where it is when open (the screen's coordinates, which are the app window's) and the finger it grows out of.
    r: Rect,
    at: (i32, i32),
    /// When it started opening, or closing (and how far open it was then).
    t0: u64,
    closing: Option<i32>,
    pressed: Option<usize>,
    /// The last step drawn (of 1000; -1: none yet).
    drawn: i32,
    /// Recents took the app into its card while the menu was open: how far the card has come (thousandths, `proto::card_progress`) and how far open the menu was
    /// then. It closes with the card instead of the clock, and is gone when the card is a card.
    card: Option<(i32, i32)>,
}

/// A dialog box on screen: a window of its own over the app's whole window.
/// A short notice, on its way in, there, or on its way out.
struct OpenNotice {
    win: Window,
    text: String,
    r: Rect,
    t0: u64,
    drawn: i32,
}

struct OpenDialog {
    tag: u32,
    what: Modal,
    win: Window,
    /// When it started to come, or to go.
    t0: u64,
    closing: bool,
    /// The button or row a finger is on.
    pressed: Option<usize>,
    /// The last step drawn (of 1000; -1: none).
    drawn: i32,
    /// Its picture is old (a finger came on a button, or left).
    stale: bool,
}

/// A dropdown's list on screen.
struct OpenDrop {
    list: Dropdown,
    win: Window,
    t0: u64,
    /// When it began to roll up: how far open it was.
    closing: Option<i32>,
    drawn: i32,
    stale: bool,
}

struct State<V: View> {
    h: AppWindow,
    view: V,
    win: Windows,
    w: Window,
    theme: Theme,
    menu: Option<OpenMenu>,
    /// A finger down on the window that may become a long press: its id, where, since when.
    hold: Option<(u8, i32, i32, u64)>,
    gesture: Option<Gesture>,
    /// The refresh bar: its window, how far it shows (of 1000), and when it goes (after the finger let go).
    bar: Option<(Window, u32, Option<u64>)>,
    /// The parts of the last frame that scroll and are not at their top ([`Frame::scrolled_down`]).
    scrolled_down: Vec<Rect>,
    /// Whether the page of the last frame may be pulled down as a whole, how far down it is now, and how it springs back (from where, since when).
    gives: bool,
    page_top: i32,
    stretch: i32,
    spring: Option<(i32, u64)>,
    /// A finger whose touches the view no longer gets (it opened a menu, or closed one).
    swallow: Option<u8>,
    /// A text field of the view is being typed in (as last drawn, and as the window service was told).
    input: Option<(ui::InputKind, u16)>,
    /// The view's parts that scroll, each a window of its own over the app window: a layer the window service keeps and moves ([`ui::Frame::scrolled`]).
    parts: Vec<Part<Window>>,
    /// The places the view left see-through in its last frame (the page is cut out there; a change is drawn again at once).
    holes: Vec<Rect>,
    /// And those of the pieces of its parts that scroll, by their keys ([`ui::Frame::remembering`]).
    piece_holes: Vec<(u32, bool, Vec<Rect>)>,
    /// The page (all but what scrolls) as it was last sent; empty: to be sent whatever it is.
    page_sent: Vec<u8>,
    /// The picker over the view's page, while one is asked for.
    picker: Option<Picker>,
    /// When what the system draws over the page last moved.
    stepped: metallium_programs::time::Instant,
    /// The page last drawn is still on its way to how it looks (`Frame::is_fading`).
    fading: bool,
    /// The dropdown that is open, the rows of the dropdowns the page has, and where a finger last was on the window.
    drop: Option<OpenDrop>,
    drops: Vec<Rect>,
    touched: (i32, i32),
    /// A short notice at its bottom.
    notice: Option<OpenNotice>,
    /// The dialog box over it.
    dialog: Option<OpenDialog>,
}

/// The window service, as [`pieces::place`] uses it: `app` is the app's window.
struct Screen<'a> {
    win: &'a Windows,
    app: Window,
}

impl pieces::Stage<Window> for Screen<'_> {
    fn hold(&mut self) -> bool {
        self.win.hold(self.app, true).is_ok()
    }
    fn create(&mut self, size: (u32, u32)) -> Option<Window> {
        self.win.create(Kind::Popup, size, Some(self.app)).ok()
    }
    fn destroy(&mut self, w: Window) {
        self.win.destroy(w);
    }
    fn draw(&mut self, w: Window, list: &metallium_draw::CommandList) {
        let _ = self.win.draw(w, list, false);
    }
    fn set_layer(&mut self, w: Window, layer: pieces::Layer) {
        let _ = self.win.set_layer_rect(w, layer);
    }
    fn move_layers(&mut self, moves: &[(Window, pieces::Layer)]) {
        let _ = self.win.set_layer_rects(moves);
    }
    fn set_rect(&mut self, w: Window, r: Rect) {
        let _ = self.win.set_rect(w, r.x, r.y, r.w as u32, r.h as u32);
    }
}

async fn run<V: View>(h: AppWindow, title: String, view: V) {
    let win: Windows = loop {
        match connect() {
            Some(w) => break w,
            None => async_rt::sleep(30).await,
        }
    };
    let w: Window = loop {
        match win.create(Kind::App, (0, 0), None) {
            Ok(w) => break w,
            Err(_) => async_rt::sleep(30).await,
        }
    };
    let _ = win.set_title(w, &title);
    h.win.set(Some(w));
    h.sys.set(Some(win));
    // (the system's look: read now and again whenever the window is told something, since a new look comes with a CONFIGURE; the window service puts its glass under the
    // window itself)
    let theme = win.theme().unwrap_or_default();
    // (the time zone comes the same way)
    if let Ok(z) = win.time_zone(None) {
        crate::clock::set_zone(z);
    }
    let mut s = State { h, view, win, w, theme, menu: None, hold: None, gesture: None, bar: None, scrolled_down: Vec::new(), gives: false, page_top: 0, stretch: 0, spring: None, swallow: None, input: None, parts: Vec::new(), holes: Vec::new(), piece_holes: Vec::new(), page_sent: Vec::new(), picker: None, fading: false, stepped: metallium_programs::time::Instant::now(), drop: None, drops: Vec::new(), touched: (0, 0), dialog: None, notice: None };
    // (sending the last picture took long: the window service was waited for)
    let mut paced = false;
    loop {
        // (while a menu moves, every tick; while a finger may be held, often enough to open the menu on time)
        let moving = s.h.shown.get() && (s.fading || s.picker.as_ref().map_or_else(|| s.view.animating(ticks()), |p| p.animating(ticks())));
        let wait = if moving || s.spring.is_some() || s.menu.as_ref().is_some_and(|m| m.closing.is_some() || m.drawn < 1000) || s.dialog.as_ref().is_some_and(|d| d.closing || d.drawn != 1000) || s.drop.as_ref().is_some_and(|d| d.closing.is_some() || d.drawn != 1000 || d.list.animating(ticks())) || s.notice.as_ref().is_some_and(|n| n.drawn != 1000) { 1 } else if s.hold.is_some() || s.notice.is_some() { 5 } else { 10 };
        // (while something moves, and sending the last picture waited for the window service: that wait is the screen's beat, and the next picture is drawn at
        // once. A timer's ticks of 10 ms on top of it drew the pictures unevenly, and some too late for the screen's)
        let event = if moving && core::mem::take(&mut paced) {
            async_rt::yield_now().await;
            s.win.poll_event()
        } else {
            async_rt::timeout(wait, s.win.next_event()).await.ok()
        };
        if let Some(e) = event {
            let mut configured = matches!(e, Event::Configure { .. });
            s.handle(e);
            while let Some(e) = s.win.poll_event() {
                configured |= matches!(e, Event::Configure { .. });
                s.handle(e);
            }
            if configured {
                if let Some(z) = s.win.time_zone(None).ok().filter(|&z| z != crate::clock::zone_id()) {
                    crate::clock::set_zone(z);
                    s.h.dirty.set(true);
                }
                if let Ok(t) = s.win.theme() {
                    if t != s.theme {
                        s.theme = t;
                        s.h.dirty.set(true);
                        if let Some(m) = s.menu.as_mut() {
                            m.drawn = -1;
                        }
                    }
                }
            }
        }
        // (full screen asked for, or not any more: the window service is told)
        let (want, sent) = s.h.full.get();
        if want != sent && s.win.fullscreen(s.w, want).is_ok() {
            s.h.full.set((want, want));
        }
        let shown = s.win.is_shown(s.w);
        if shown && !s.h.shown.get() {
            s.h.dirty.set(true); // (it was hidden: what it shows may be old)
        }
        if !shown {
            s.page_sent.clear();
            // (the app left the screen: its menu goes at once, a held finger is forgotten)
            s.drop_menu();
            s.drop_bar();
            s.drop_notice();
            s.drop_dropdown();
            s.hold = None;
            s.gesture = None;
        }
        s.h.shown.set(shown);
        s.h.in_card.set(shown && s.win.is_in_card(s.w));
        s.long_press();
        s.open_picker();
        let asked = s.h.menu.borrow_mut().take();
        if let Some((at, m)) = asked {
            if shown {
                s.open_menu(at, m);
            }
        }
        s.step_menu();
        if s.bar.is_some_and(|b| b.2.is_some_and(|t| ticks() >= t)) {
            s.drop_bar();
        }
        if moving {
            s.h.dirty.set(true);
        }
        s.step_spring();
        let size = s.win.size(s.w);
        // (under a dialog the page stays as it is: a part drawn anew would come to lie over it)
        if shown && s.h.dirty.get() && size.0 > 0 && size.1 > 0 && s.dialog.as_ref().is_none_or(|d| d.closing) && s.drop.as_ref().is_none_or(|d| d.closing.is_some()) {
            s.h.dirty.set(false);
            let (insets, now) = (s.win.insets(s.w), ticks());
            crate::anim::frame();
            let mut frame = s.picture(size, insets, now);
            // (the page goes first and is cut where the view left holes last time: if they are elsewhere now, it is drawn again before anything is shown)
            if frame.holes() != s.holes.as_slice() {
                s.holes = frame.holes().to_vec();
                frame = s.picture(size, insets, now);
            }
            // (the keyboard is up while a text field drawn is being typed in)
            // (asked for before the page is sent: sending waits for the window service, and the keyboard would start that much later)
            let input = frame.input_wanted();
            if input != s.input {
                s.input = input;
                let (kind, serial) = input.unwrap_or_default();
                let _ = s.win.input_as(s.w, input.is_some(), kind, serial);
            }
            s.scrolled_down = frame.scrolled_down().to_vec();
            s.gives = frame.gives();
            s.page_top = frame.body();
            s.drops = frame.dropdowns().to_vec();
            s.fading = frame.is_fading();
            let (list, parts) = frame.into_parts();
            s.piece_holes = parts.iter().map(|p| (p.key, p.paged, p.holes.clone())).collect();
            let way = s.h.way.replace(0);
            if way != 0 {
                let _ = s.win.transition(s.w, way);
                // (what moves in is the picture that comes after: it is sent, the same or not)
                s.page_sent.clear();
            }
            // (made ready before anything is sent: a frame's requests follow one another at once, and the window service does not draw the screen between two)
            let page = metallium_draw::wire::encode(&list).unwrap_or_default();
            let sending = metallium_programs::time::Instant::now();
            let held = s.place_parts(size.0, parts);
            // (the page itself, behind what scrolls, is the same from frame to frame while a page scrolls: sending it again would only wait for the window
            // service to finish its frame, and hold the next move back by that long)
            if page != s.page_sent && s.win.draw(s.w, &list, false).is_ok() {
                s.page_sent = page;
            }
            if held {
                let _ = s.win.hold(s.w, false);
            }
            paced = sending.elapsed().as_micros() >= 3000;
        }
        s.open_dropdown();
        s.step_dropdown();
        s.open_dialog();
        s.step_dialog();
        s.open_notice();
        s.step_notice();
    }
}

impl<V: View> State<V> {
    /// The view drawn into a frame, over a black page with the holes of the last one.
    fn picture(&mut self, size: (u32, u32), insets: (u32, u32), now: u64) -> Frame {
        let mut frame = Frame::new(size, insets, self.theme).at(now).layered().over_wallpaper().remembering(self.piece_holes.clone());
        ui::fill_page(frame.list(), Rect::new(0, 0, size.0 as i32, size.1 as i32), &self.holes);
        match self.picker.as_mut() {
            Some(p) => p.draw(&mut frame),
            None => self.view.draw(&mut frame),
        }
        frame
    }

    /// Show the dialog the view asked for (after the page was drawn: it lies over the parts of the page that scroll).
    fn open_dialog(&mut self) {
        if !self.h.shown.get() {
            return;
        }
        let Some((tag, what)) = self.h.asked_dialog.borrow_mut().take() else { return };
        self.drop_menu();
        self.drop_dialog();
        self.hold = None;
        self.gesture = None;
        self.drop_dropdown();
        let (size, insets) = self.room();
        let panel = what.panel(size, insets);
        let Ok(win) = self.win.create(Kind::Popup, (panel.w as u32, panel.h as u32), Some(self.w)) else { return };
        // (not to be seen until its first step has put it where it comes from)
        let _ = self.win.set_fade(win, 255);
        self.dialog = Some(OpenDialog { tag, what, win, t0: ticks(), closing: false, pressed: None, drawn: -1, stale: true });
        self.step_dialog();
    }

    /// The window's size, and what the bars take of it (top, bottom).
    fn room(&self) -> ((i32, i32), (i32, i32)) {
        let (size, insets) = (self.win.size(self.w), self.win.insets(self.w));
        ((size.0 as i32, size.1 as i32), (insets.0 as i32, insets.1 as i32))
    }

    fn drop_dialog(&mut self) {
        if let Some(d) = self.dialog.take() {
            self.win.destroy(d.win);
        }
    }

    /// Send the dialog or sheet away, `chosen` being the button or row that answered it (`None`: none did).
    fn answer_dialog(&mut self, chosen: Option<usize>) {
        let Some(d) = self.dialog.as_mut().filter(|d| !d.closing) else { return };
        d.closing = true;
        d.pressed = None;
        d.drawn = -1;
        d.t0 = ticks();
        let tag = d.tag;
        match (&d.what, chosen) {
            (Modal::Dialog(_), c) => self.view.answered(tag, c == Some(1)),
            (Modal::Sheet(_), Some(i)) => self.view.sheet_chosen(tag, i),
            (Modal::Sheet(_), None) => {}
        }
        self.h.dirty.set(true);
    }

    /// A finger on the dialog's or sheet's own window.
    fn dialog_pointer(&mut self, phase: Phase, x: i32, y: i32) {
        let (size, insets) = self.room();
        let Some(d) = self.dialog.as_mut().filter(|d| !d.closing) else { return };
        let panel = d.what.panel(size, insets);
        let on = d.what.at(size, insets, x + panel.x, y + panel.y);
        let was = d.pressed;
        match phase {
            Phase::Down => d.pressed = on,
            Phase::Move if d.pressed != on => d.pressed = None,
            Phase::Move => return,
            Phase::Up => {
                if let Some(at) = d.pressed.filter(|&p| on == Some(p)) {
                    self.answer_dialog(Some(at));
                    return;
                }
                d.pressed = None;
            }
            _ => d.pressed = None,
        }
        d.stale |= d.pressed != was;
    }

    /// Show the dropdown the view asked for, under the box that was tapped.
    fn open_dropdown(&mut self) {
        if !self.h.shown.get() || !matches!(*self.h.asked_pick.borrow(), Some((_, Pick::List { .. }))) {
            return;
        }
        let Some((tag, Pick::List { items, chosen, .. })) = self.h.asked_pick.borrow_mut().take() else { return };
        self.drop_menu();
        self.drop_dropdown();
        self.hold = None;
        self.gesture = None;
        let (size, insets) = self.room();
        // (asked for some other way than by a tap on a dropdown: under the finger)
        let (x, y) = self.touched;
        let anchor = self.drops.iter().find(|r| r.contains(x, y)).map_or(Rect::new(x, y, 1, 1), |&r| dropdown::value_box(r));
        let list = Dropdown::new(tag, items, chosen, anchor, size, insets);
        let r = list.rect;
        let Ok(win) = self.win.create(Kind::Popup, (r.w as u32, r.h as u32), Some(self.w)) else { return };
        // (its picture is the whole list all along, and its rectangle what of it shows: unrolling draws nothing)
        let _ = self.win.set_layer_rect(win, (r.x, r.y, r.w as u32, r.h as u32));
        let _ = self.win.set_rect(win, r.x, if list.up { r.y + r.h - 1 } else { r.y }, r.w as u32, 1);
        // (the chosen item is Magic: the wallpaper in its letters)
        let _ = self.win.magic_under(win, true);
        self.drop = Some(OpenDrop { list, win, t0: ticks(), closing: None, drawn: -1, stale: true });
        self.step_dropdown();
    }

    fn drop_dropdown(&mut self) {
        if let Some(d) = self.drop.take() {
            self.win.destroy(d.win);
        }
    }

    /// Roll the dropdown up (from as far open as it is).
    fn close_dropdown(&mut self) {
        if let Some(d) = self.drop.as_mut().filter(|d| d.closing.is_none()) {
            d.closing = Some(d.drawn.max(0));
            d.t0 = ticks();
            self.h.dirty.set(true);
        }
    }

    fn dropdown_pointer(&mut self, id: u8, phase: Phase, x: i32, y: i32) {
        let Some(d) = self.drop.as_mut().filter(|d| d.closing.is_none()) else { return };
        match d.list.pointer(id, phase, x, y, ticks()) {
            dropdown::Outcome::Nothing => {}
            dropdown::Outcome::Changed => d.stale = true,
            dropdown::Outcome::Chosen(i) => {
                let tag = d.list.tag;
                self.close_dropdown();
                self.view.picked(tag, Picked::Item(i));
                self.h.dirty.set(true);
            }
        }
    }

    /// Whether what moves over the page moved too lately to move again. (Every request brings events, which woke the loop again at once: with the time between ticks
    /// each wake found it a little further on, and the requests came faster than the window service could draw them.)
    fn hurried(&self) -> bool {
        self.stepped.elapsed().as_millis() < STEP_MS
    }

    /// The dropdown's next step: how much of it shows, and its items where they are now.
    fn step_dropdown(&mut self) {
        let hurried = self.hurried();
        let Some(d) = self.drop.as_mut() else { return };
        let now = ticks();
        crate::anim::frame();
        let t = match d.closing {
            None => ui::ease_out(crate::anim::progress(now, d.t0, DROP_IN_TICKS)),
            Some(from) => {
                let k = crate::anim::progress(now, d.t0, DROP_OUT_TICKS);
                if k >= 1000 {
                    self.drop_dropdown();
                    return;
                }
                from * (1000 - ui::ease_out(k)) / 1000
            }
        };
        let first = d.drawn < 0;
        let moved = t != d.drawn;
        let scrolls = d.list.animating(now);
        if (!moved && !d.stale && !scrolls) || (hurried && !first && !d.stale && t != 1000) {
            return;
        }
        let redraw = first || d.stale || scrolls;
        d.drawn = t;
        d.stale = false;
        self.stepped = metallium_programs::time::Instant::now();
        let r = d.list.rect;
        if moved {
            let h = (r.h * t / 1000).max(1);
            let _ = self.win.set_rect(d.win, r.x, if d.list.up { r.y + r.h - h } else { r.y }, r.w as u32, h as u32);
        }
        if redraw {
            let list = d.list.list(&self.theme, now);
            let _ = self.win.draw(d.win, &list, false);
        }
    }

    /// Show the notice the view asked for.
    fn open_notice(&mut self) {
        if !self.h.shown.get() {
            return;
        }
        let Some(text) = self.h.asked_notice.borrow_mut().take() else { return };
        self.drop_notice();
        let (size, insets) = (self.win.size(self.w), self.win.insets(self.w));
        let r = dialog::notice_rect((size.0 as i32, size.1 as i32), (insets.0 as i32, insets.1 as i32), &text);
        let Ok(win) = self.win.create(Kind::Popup, (r.w as u32, r.h as u32), Some(self.w)) else { return };
        self.notice = Some(OpenNotice { win, text, r, t0: ticks(), drawn: -1 });
        self.step_notice();
        let _ = self.win.set_rect(win, r.x, r.y, r.w as u32, r.h as u32);
    }

    fn drop_notice(&mut self) {
        if let Some(n) = self.notice.take() {
            self.win.destroy(n.win);
        }
    }

    /// The notice's next step: in, staying, out.
    fn step_notice(&mut self) {
        let hurried = self.hurried();
        let Some(n) = self.notice.as_mut() else { return };
        let now = ticks();
        crate::anim::frame();
        let dt = now.saturating_sub(n.t0);
        let t = if dt < OPEN_TICKS {
            ui::ease_out(crate::anim::progress(now, n.t0, OPEN_TICKS))
        } else if dt < NOTICE_TICKS {
            1000
        } else if dt < NOTICE_TICKS + CLOSE_TICKS {
            1000 - ui::ease_out(crate::anim::progress(now, n.t0 + NOTICE_TICKS, CLOSE_TICKS))
        } else {
            self.drop_notice();
            return;
        };
        if t != n.drawn && (!hurried || n.drawn < 0 || t == 1000) {
            n.drawn = t;
            self.stepped = metallium_programs::time::Instant::now();
            let list = dialog::notice_list(&self.theme, (n.r.w, n.r.h), &n.text, t);
            let _ = self.win.draw(n.win, &list, false);
        }
    }

    /// The dialog's next step: how far in it is. It is drawn once and moved, which costs next to nothing.
    fn step_dialog(&mut self) {
        let (size, insets) = self.room();
        let hurried = self.hurried();
        let Some(d) = self.dialog.as_mut() else { return };
        let now = ticks();
        crate::anim::frame();
        let t = if d.closing {
            let k = crate::anim::progress(now, d.t0, CARD_OUT_TICKS);
            if k >= 1000 {
                self.drop_dialog();
                self.h.dirty.set(true);
                return;
            }
            1000 - ui::ease_out(k)
        } else {
            ui::ease_out(crate::anim::progress(now, d.t0, CARD_IN_TICKS))
        };
        if d.stale {
            d.stale = false;
            let list = d.what.list(&self.theme, size, insets, d.pressed);
            let _ = self.win.draw(d.win, &list, false);
        }
        if t == d.drawn || (hurried && d.drawn >= 0 && t != 1000) {
            return;
        }
        d.drawn = t;
        self.stepped = metallium_programs::time::Instant::now();
        let panel = d.what.panel(size, insets);
        // (a dialog comes down from beyond the top, a sheet up from beyond the bottom)
        let away = panel.h * CARD_RISE_PCT / 100 * (1000 - t) / 1000;
        let y = if matches!(d.what, Modal::Dialog(_)) { panel.y - away } else { panel.y + away };
        let seen = t as i64 * t as i64 * (3000 - 2 * t as i64) / 1_000_000;
        let _ = self.win.set_rect(d.win, panel.x, y, panel.w as u32, panel.h as u32);
        let _ = self.win.set_fade(d.win, (255 - 255 * seen / 1000) as u8);
    }

    /// Show the picker the view asked for.
    fn open_picker(&mut self) {
        // (a list is a dropdown, opened over the page as it is: `open_dropdown`)
        if matches!(*self.h.asked_pick.borrow(), Some((_, Pick::List { .. }))) {
            return;
        }
        let Some((tag, what)) = self.h.asked_pick.borrow_mut().take() else { return };
        self.drop_menu();
        self.drop_bar();
        self.hold = None;
        self.gesture = None;
        self.picker = Picker::new(tag, what);
        self.h.transition(Transition::Rise);
        self.h.dirty.set(true);
    }

    /// What a touch on the picker, or a key, made of it.
    fn picker_did(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Nothing => return,
            Outcome::Changed => {}
            Outcome::Done(value) => {
                // (the page is back at once: a way out that takes its time is only in the way)
                let Some(p) = self.picker.take() else { return };
                self.view.picked(p.tag, value);
            }
            Outcome::Cancelled => self.picker = None,
        }
        self.h.dirty.set(true);
    }

    /// The pieces of the view's parts that scroll into their windows ([`pieces::place`]). Returns whether the screen was held: the caller releases it when the
    /// rest of the frame is sent.
    fn place_parts(&mut self, sw: u32, parts: Vec<ui::Scrolled>) -> bool {
        let old = core::mem::take(&mut self.parts);
        let mut screen = Screen { win: &self.win, app: self.w };
        let (now, held) = pieces::place(&mut screen, old, sw, parts);
        self.parts = now;
        held
    }

    fn handle(&mut self, e: Event) {
        // (a part that scrolls is the app window's: its touches (in its picture's coordinates), keys and back are the view's as the window's are)
        let e = match e {
            Event::Pointer { window, id, phase, x, y } => match self.parts.iter().find(|p| p.win.0 == window) {
                Some(p) => Event::Pointer { window: self.w.0, id, phase, x: x + p.layer.0, y: y + p.layer.1 },
                None => e,
            },
            Event::Key { window, code, down, mods } if self.parts.iter().any(|p| p.win.0 == window) => Event::Key { window: self.w.0, code, down, mods },
            Event::Close { window } if self.parts.iter().any(|p| p.win.0 == window) => Event::Close { window: self.w.0 },
            e => e,
        };
        let (h, w) = (self.h.clone(), self.w);
        let menu_win = self.menu.as_ref().map(|m| m.win.0);
        match e {
            Event::Configure { window, .. } if window == w.0 => {
                self.page_sent.clear();
                h.dirty.set(true);
            }
            Event::Configure { window, state, .. } if Some(window) == menu_win => self.menu_in_card(crate::proto::card_progress(state)),
            Event::Pointer { window, id, phase, x, y } if Some(window) == menu_win => self.menu_pointer(id, phase, x, y),
            Event::Pointer { window, phase, x, y, .. } if self.dialog.as_ref().is_some_and(|d| d.win.0 == window) => self.dialog_pointer(phase, x, y),
            // (a touch beside a dialog does nothing; beside a sheet it closes it)
            Event::Pointer { window, id, phase: Phase::Down, .. } if window == w.0 && self.dialog.as_ref().is_some_and(|d| !d.closing) => {
                self.swallow = Some(id);
                if self.dialog.as_ref().is_some_and(|d| matches!(d.what, Modal::Sheet(_))) {
                    self.answer_dialog(None);
                }
            }
            Event::Pointer { window, id, phase, x, y } if self.drop.as_ref().is_some_and(|d| d.win.0 == window) => self.dropdown_pointer(id, phase, x, y),
            // (a touch beside a dropdown closes it, and only that)
            Event::Pointer { window, id, phase: Phase::Down, .. } if window == w.0 && self.drop.as_ref().is_some_and(|d| d.closing.is_none()) => {
                self.swallow = Some(id);
                self.close_dropdown();
            }
            Event::Key { window, code, down, .. } if self.drop.as_ref().is_some_and(|d| d.closing.is_none() && (window == w.0 || window == d.win.0)) => {
                if code == ui::keymap::ESC && down {
                    self.close_dropdown();
                }
            }
            Event::Close { window } if self.drop.as_ref().is_some_and(|d| d.closing.is_none() && (window == w.0 || window == d.win.0)) => self.close_dropdown(),
            Event::Key { window, code, down, .. } if self.dialog.as_ref().is_some_and(|d| !d.closing && (window == w.0 || window == d.win.0)) => {
                if code == ui::keymap::ESC && down {
                    self.answer_dialog(None);
                }
            }
            Event::Close { window } if self.dialog.as_ref().is_some_and(|d| !d.closing && (window == w.0 || window == d.win.0)) => self.answer_dialog(None),
            Event::Pointer { window, id, phase, x, y } if window == w.0 && self.picker.is_some() => {
                if let Some(p) = self.picker.as_mut() {
                    let outcome = p.pointer(id, phase, x, y, ticks());
                    self.picker_did(outcome);
                }
            }
            Event::Key { window, code, down, .. } if window == w.0 && self.picker.is_some() => {
                if code == ui::keymap::ESC && down {
                    self.picker_did(Outcome::Cancelled);
                }
            }
            Event::Close { window } if window == w.0 && self.picker.is_some() => self.picker_did(Outcome::Cancelled),
            Event::Pointer { window, id, phase, x, y } if window == w.0 => {
                if self.swallow == Some(id) {
                    if matches!(phase, Phase::Up | Phase::Cancel) {
                        self.swallow = None;
                    }
                    return;
                }
                if phase == Phase::Down && self.menu.as_ref().is_some_and(|m| m.closing.is_none()) {
                    // (a touch outside the menu closes it, and only that)
                    self.close_menu();
                    self.swallow = Some(id);
                    return;
                }
                match phase {
                    Phase::Down => self.hold = Some((id, x, y, ticks())),
                    Phase::Move => {
                        if self.hold.is_some_and(|(i, hx, hy, _)| i == id && ((x - hx).abs() > HOLD_SLOP || (y - hy).abs() > HOLD_SLOP)) {
                            self.hold = None;
                        }
                    }
                    _ => {
                        if self.hold.is_some_and(|hd| hd.0 == id) {
                            self.hold = None;
                        }
                    }
                }
                self.touched = (x, y);
                let phase = self.gesture(id, phase, x, y);
                if self.view.pointer(id, phase, x, y) {
                    h.dirty.set(true);
                }
            }
            Event::Key { window, code, down, .. } if (window == w.0 || Some(window) == menu_win) && self.menu.is_some() => {
                // (Escape closes a menu; while one is open, keys are its)
                if code == 1 && down {
                    self.close_menu();
                }
            }
            Event::Key { window, code, down, mods } if window == w.0 => {
                if self.view.key(code, down, mods) {
                    h.dirty.set(true);
                }
            }
            Event::Close { window } if window == w.0 || Some(window) == menu_win => {
                if self.menu.as_ref().is_some_and(|m| m.closing.is_none()) {
                    self.close_menu();
                } else if self.input.is_some() {
                    // (back while typing: typing is over (the field hears Escape), the keyboard goes; the app stays)
                    let a = self.view.key(ui::keymap::ESC, true, 0);
                    let b = self.view.key(ui::keymap::ESC, false, 0);
                    if a || b {
                        h.dirty.set(true);
                    }
                } else if self.view.back() {
                    // (the page before comes in from the left, unless the view said otherwise)
                    if h.way.get() == 0 {
                        h.transition(Transition::Back);
                    }
                    h.dirty.set(true);
                } else {
                    let _ = metallium_programs::apps::move_to_background();
                }
            }
            _ => {}
        }
    }

    /// Follow a finger for the window's own gestures. The phase the view is to see: `Cancel` for a finger whose lifting was a gesture.
    fn gesture(&mut self, id: u8, phase: Phase, x: i32, y: i32) -> Phase {
        match phase {
            Phase::Down => {
                // (a first finger only, and not while typing or over a part that would scroll up)
                let pull = self.view.can_refresh() && !self.h.full.get().0 && self.input.is_none() && !self.scrolled_down.iter().any(|r| r.contains(x, y));
                self.gesture = match self.gesture {
                    None => Some(Gesture { id, x, y, t0: ticks(), pull, taken: false }),
                    // (two fingers: neither is a gesture)
                    Some(_) => None,
                };
                phase
            }
            Phase::Move => {
                let Some(g) = self.gesture.as_mut().filter(|g| g.id == id && g.pull) else { return phase };
                let (k, dy) = (gesture::pull(x - g.x, y - g.y), y - g.y);
                let first = k > 0 && self.gives && !g.taken;
                g.taken |= first;
                let taken = g.taken;
                if taken {
                    // (it follows the finger and gives only so far, as a part that scrolls does)
                    self.stretch = (dy.max(0) * GIVE / 1000).min(self.win.size(self.w).1 as i32 / 5);
                    self.spring = None;
                    self.show_pull();
                }
                self.show_bar(k, None);
                // (the view's touch ends where the page begins to move: nothing under the finger is pressed or tapped by it, and it hears no more of it)
                if first { Phase::Cancel } else if taken { Phase::Hover } else { phase }
            }
            Phase::Up => {
                let Some(g) = self.gesture.take().filter(|g| g.id == id) else { return phase };
                let (dx, dy) = (x - g.x, y - g.y);
                self.let_go();
                if g.pull && gesture::pull(dx, dy) >= 1000 {
                    // (the view's touch ends first: what it was dragging springs back)
                    self.view.pointer(id, Phase::Cancel, x, y);
                    self.view.refresh();
                    self.h.dirty.set(true);
                    self.show_bar(1000, Some(ticks() + BAR_TICKS));
                    return Phase::Cancel;
                }
                self.drop_bar();
                if g.taken {
                    return Phase::Cancel;
                }
                if let Some(dir) = gesture::swipe(dx, dy, ticks().saturating_sub(g.t0)) {
                    if self.view.swipe(dir, g.x, g.y) {
                        self.h.dirty.set(true);
                        return Phase::Cancel;
                    }
                }
                phase
            }
            _ => {
                self.gesture = None;
                self.let_go();
                self.drop_bar();
                phase
            }
        }
    }

    /// The pulled page springs back.
    fn let_go(&mut self) {
        if self.stretch > 0 && self.spring.is_none() {
            self.spring = Some((self.stretch, ticks()));
        }
    }

    fn step_spring(&mut self) {
        let Some((from, t0)) = self.spring else { return };
        let now = ticks();
        crate::anim::frame();
        let k = crate::anim::progress(now, t0, SPRING_TICKS);
        self.stretch = from - from * ui::ease_out(k) / 1000;
        if k >= 1000 {
            (self.stretch, self.spring) = (0, None);
        }
        self.show_pull();
    }

    /// The page as far down as the finger (or the spring) has it: the window service moves the picture it has.
    fn show_pull(&mut self) {
        let _ = self.win.pull(self.w, self.page_top.max(0) as u32, self.stretch.max(0) as u32);
    }

    /// The refresh bar, `done` of 1000 along (0: none), under the status bar and over everything of the app; gone at tick `until`, if given.
    fn show_bar(&mut self, done: u32, until: Option<u64>) {
        if done == 0 {
            self.drop_bar();
            return;
        }
        if self.bar.is_some_and(|b| b.1 == done && b.2 == until) {
            return;
        }
        let (width, top) = (self.win.size(self.w).0, self.win.insets(self.w).0);
        let win = match self.bar {
            Some(b) => b.0,
            None => {
                let Ok(win) = self.win.create(Kind::Popup, (width, BAR_H), Some(self.w)) else { return };
                // (it lies over the app's page: the wallpaper under it, so that its Magic is the wallpaper and not the page)
                let _ = self.win.magic_under(win, true);
                let _ = self.win.set_rect(win, 0, top as i32, width, BAR_H);
                win
            }
        };
        let mut f = Frame::new((width, BAR_H), (0, 0), self.theme).over_wallpaper();
        f.progress(Rect::new(0, 0, width as i32, BAR_H as i32), done);
        let (list, _) = f.into_parts();
        let _ = self.win.draw(win, &list, false);
        self.bar = Some((win, done, until));
    }

    fn drop_bar(&mut self) {
        if let Some((win, _, _)) = self.bar.take() {
            self.win.destroy(win);
        }
    }

    /// A finger held still long enough: the view's menu for that place.
    fn long_press(&mut self) {
        let Some((id, x, y, t0)) = self.hold else { return };
        if ticks().saturating_sub(t0) < HOLD_TICKS {
            return;
        }
        self.hold = None;
        if self.view.long_press(x, y) {
            // (the view's touch ends here)
            self.view.pointer(id, Phase::Cancel, x, y);
            self.swallow = Some(id);
            self.gesture = None;
            self.drop_bar();
            let _ = self.win.vibrate(20, 60);
            self.h.dirty.set(true);
            return;
        }
        if let Some(m) = self.view.context_menu(x, y) {
            // (the view's touch ends here: the finger is the menu's)
            if self.view.pointer(id, Phase::Cancel, x, y) {
                self.h.dirty.set(true);
            }
            self.swallow = Some(id);
            self.gesture = None;
            self.drop_bar();
            self.open_menu((x, y), m);
        }
    }

    fn open_menu(&mut self, at: (i32, i32), menu: Menu) {
        self.drop_menu();
        if menu.is_empty() {
            return;
        }
        let size = self.win.size(self.w);
        let r = ui::menu_rect((size.0 as i32, size.1 as i32), {
            let i = self.win.insets(self.w);
            (i.0 as i32, i.1 as i32)
        }, at, &menu);
        let Ok(win) = self.win.create(Kind::Popup, (r.w as u32, r.h as u32), Some(self.w)) else { return };
        self.menu = Some(OpenMenu { menu, win, r, at, t0: ticks(), closing: None, pressed: None, drawn: -1, card: None });
        // (its first step is given whole before it has a place, so that it never shows half set up)
        self.step_menu();
        let _ = self.win.set_rect(win, r.x, r.y, r.w as u32, r.h as u32);
    }

    /// Start closing the menu (from as far open as it is).
    fn close_menu(&mut self) {
        if let Some(m) = self.menu.as_mut() {
            if m.closing.is_none() {
                m.closing = Some(m.drawn.max(0));
                m.t0 = ticks();
            }
        }
    }

    /// The menu gone at once.
    fn drop_menu(&mut self) {
        if let Some(m) = self.menu.take() {
            self.win.destroy(m.win);
        }
    }

    fn menu_pointer(&mut self, _id: u8, phase: Phase, x: i32, y: i32) {
        let Some(m) = self.menu.as_mut() else { return };
        if m.closing.is_some() {
            return;
        }
        let at = ui::menu_item_at((m.r.w, m.r.h), &m.menu, x, y).filter(|&i| m.menu.enabled(i));
        match phase {
            Phase::Down | Phase::Move => {
                if m.pressed != at {
                    m.pressed = at;
                    m.drawn = -1;
                }
            }
            Phase::Up => {
                let (tag, chosen) = (m.menu.tag, at.filter(|&i| m.pressed == Some(i)));
                self.close_menu();
                if let Some(i) = chosen {
                    // (told at once: the app answers while its menu fades)
                    if self.view.menu_chosen(tag, i) {
                        self.h.dirty.set(true);
                    }
                }
            }
            _ => {
                m.pressed = None;
                m.drawn = -1;
            }
        }
    }

    /// Recents' card has the app (`card`: how far it has come), or not any more: the menu closes with the card; back out of it, it closes by the clock from there.
    fn menu_in_card(&mut self, card: Option<i32>) {
        let Some(m) = self.menu.as_mut() else { return };
        match (card, m.card) {
            (Some(k), Some((_, from))) => m.card = Some((k, from)),
            (Some(k), None) => {
                m.card = Some((k, m.drawn.max(0)));
                m.closing = Some(m.drawn.max(0));
            }
            (None, Some((k, from))) => {
                m.card = None;
                m.closing = Some(from * (1000 - k) / 1000);
                m.t0 = ticks();
            }
            (None, None) => {}
        }
    }

    /// The menu's next step: its place, glass, shadow and picture for how far open it is now.
    fn step_menu(&mut self) {
        let hurried = self.hurried();
        let Some(m) = self.menu.as_mut() else { return };
        let now = ticks();
        crate::anim::frame();
        let t = if let Some((k, from)) = m.card {
            if k >= 1000 {
                self.drop_menu();
                return;
            }
            from * (1000 - k) / 1000
        } else {
            match m.closing {
                None => ui::ease_out(crate::anim::progress(now, m.t0, OPEN_TICKS)),
                Some(from) => {
                    let k = crate::anim::progress(now, m.t0, CLOSE_TICKS);
                    if k >= 1000 {
                        self.drop_menu();
                        return;
                    }
                    from * (1000 - ui::ease_out(k)) / 1000
                }
            }
        };
        let redraw = m.drawn < 0;
        if t == m.drawn || (hurried && !redraw && t != 1000) {
            return;
        }
        m.drawn = t;
        self.stepped = metallium_programs::time::Instant::now();
        let (s, _, _) = ui::menu_step(&self.theme, m.r, m.at, t);
        let shown = (255 * t / 1000) as u32;
        // (the picture is drawn whole once: drawn again at every step it took the processor longer than a picture of the screen lasts)
        if redraw {
            let _ = self.win.draw(m.win, &ui::menu_list(&self.theme, (m.r.w, m.r.h), &m.menu, m.pressed, 255), false);
        }
        let _ = self.win.set_fade(m.win, (255 - shown.min(255)) as u8);
        let _ = self.win.set_scale(m.win, if t >= 1000 { None } else { Some((s.x, s.y, s.w as u32, s.h as u32)) });
    }
}
