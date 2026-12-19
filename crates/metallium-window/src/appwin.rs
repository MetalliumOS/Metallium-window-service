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
use super::{connect, Windows};
use crate::Window;
use alloc::rc::Rc;
use alloc::string::String;
use core::cell::Cell;
use crate::ui::Frame;
use metallium_programs::app::AppContext;
use metallium_programs::async_rt;
use metallium_window_proto::{Event, Kind, Phase};

/// What an app shows in its main window.
pub trait View {
    /// Draw everything into `frame` (it is empty, over the window's glass; coordinates are the window's own).
    fn draw(&mut self, frame: &mut Frame);
    /// A finger (or the mouse, `id` 0) in the window's own coordinates. True: the view changed, draw it again.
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
}

/// The app's handle on its main window (cheap to clone, for the ability's callbacks).
#[derive(Clone)]
pub struct AppWindow {
    dirty: Rc<Cell<bool>>,
    shown: Rc<Cell<bool>>,
}

impl AppWindow {
    /// Draw the view again (soon: at the next turn of the window's loop, and only while it shows).
    pub fn invalidate(&self) {
        self.dirty.set(true);
    }
    /// Whether the window shows now (the app is in front).
    pub fn is_shown(&self) -> bool {
        self.shown.get()
    }
}

/// Open the app's main window with `view` in it. The window and its loop run as a task of the application's executor, from now until the application ends; without the window
/// service (no `permission = display`, or it is not up yet) it keeps trying, every 300 ms.
pub fn open<V: View + 'static>(ctx: &AppContext, title: &str, view: V) -> AppWindow {
    let handle = AppWindow { dirty: Rc::new(Cell::new(true)), shown: Rc::new(Cell::new(false)) };
    let h = handle.clone();
    let title = String::from(title);
    ctx.spawn(async move { run(h, title, view).await });
    handle
}

async fn run<V: View>(h: AppWindow, title: String, mut view: V) {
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
    // (the system's look: read now and again whenever the window is told something, since a new look comes with a CONFIGURE; the window service puts its glass under the
    // window itself)
    let mut theme = win.theme().unwrap_or_default();
    loop {
        if let Ok(e) = async_rt::timeout(10, win.next_event()).await {
            let mut configured = matches!(e, Event::Configure { .. });
            handle(&h, &mut view, w, e);
            while let Some(e) = win.poll_event() {
                configured |= matches!(e, Event::Configure { .. });
                handle(&h, &mut view, w, e);
            }
            if configured {
                if let Ok(t) = win.theme() {
                    if t != theme {
                        theme = t;
                        h.dirty.set(true);
                    }
                }
            }
        }
        let shown = win.is_shown(w);
        if shown && !h.shown.get() {
            h.dirty.set(true); // (it was hidden: what it shows may be old)
        }
        h.shown.set(shown);
        let size = win.size(w);
        if shown && h.dirty.get() && size.0 > 0 && size.1 > 0 {
            h.dirty.set(false);
            let mut frame = Frame::new(size, win.insets(w), theme);
            view.draw(&mut frame);
            let _ = win.draw(w, &frame.into_list(), false);
        }
    }
}

fn handle<V: View>(h: &AppWindow, view: &mut V, w: Window, e: Event) {
    match e {
        Event::Configure { window, .. } if window == w.0 => h.dirty.set(true),
        Event::Pointer { window, id, phase, x, y } if window == w.0 => {
            if view.pointer(id, phase, x, y) {
                h.dirty.set(true);
            }
        }
        Event::Key { window, code, down, mods } if window == w.0 => {
            if view.key(code, down, mods) {
                h.dirty.set(true);
            }
        }
        Event::Close { window } if window == w.0 => {
            if view.back() {
                h.dirty.set(true);
            } else {
                let _ = metallium_programs::apps::move_to_background();
            }
        }
        _ => {}
    }
}
