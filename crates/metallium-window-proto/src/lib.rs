//! The window protocol of Metallium-OS.
//!
//! **Requests** are `IPC_CALL`s on the compositor's endpoint, three words: `w0 = op | window << 8 | arg << 24` (window: the client's own number for the window, `0..MAX_WINDOWS`;
//! arg: 40 bits), `w1`, `w2`. The answer's first word is a status (0 or an `E_*`), the other two are results.
//!
//! **Events** come back through the client's *session page*, memory shared with the compositor: a ring of fixed-size events the compositor writes and the client reads, then a wake
//! on the sequence word ([`session::SEQ`]). There is no endpoint per client, so a client that stops reading cannot block the compositor; when the ring is full, pointer motion is
//! dropped first and a count of what was lost is kept ([`session::DROPPED`]). The page also holds the *scratch area*, where a client puts what is too long for three words
//! (a title, a piece of a command list).
//!
//! **Windows show command lists** (`metallium-draw`'s wire form): a program describes what its window looks like as data and the compositor draws it. There are no pixel buffers
//! in version 1 (a program that must draw its own pixels, a game or a video, needs them; they come with a later version). A window may mark up to [`MAX_GLASS`] rectangles of
//! itself as **glass** ([`GlassSpec`]): the compositor blurs and bends what is behind them (other windows, the wallpaper), because a program cannot see that.
//!
//! **Roles.** A window has a [`Kind`]. Apps are placed by the compositor (the whole screen, and only the one on top is shown); popups, overlays (status bar, shade, dock) and the
//! wallpaper are the system's: only a client the program manager has marked as a shell client may create them.
#![no_std]
#![forbid(unsafe_code)]

pub const VERSION: u32 = 1;
pub const MAX_WINDOWS: usize = 24;
/// (enough for a launcher's page of folders, each with its own pane: 4 rows of 5)
pub const MAX_GLASS: usize = 24;
/// The longest command list message, in bytes.
pub const MAX_LIST_BYTES: usize = 256 * 1024;
pub const MAX_TITLE: usize = 64;

/// What an administrator may take from a child's account (`op::CHILD`): a bit set is not allowed.
pub mod child {
    pub const DEVELOPER: u64 = 1;
    pub const STORAGE_INSTALL: u64 = 2;
    pub const USB_INSTALL: u64 = 4;
    pub const USB_FILES: u64 = 8;
    pub const UNINSTALL: u64 = 16;
    /// `op::CHILD`'s `what`: the bits and how many apps -> `[0, bits, apps]`; set the bits (`w1`); the app at index `w1` -> `[blocked << 8, id]`; its name -> `[0, name]`;
    /// block the app `w1 w2`, or allow it again.
    pub const GET: u8 = 0;
    pub const SET: u8 = 1;
    pub const APP: u8 = 2;
    pub const NAME: u8 = 3;
    pub const BLOCK: u8 = 4;
    pub const ALLOW: u8 = 6;
}

pub mod op {
    /// `arg` = the protocol version → `[0, session page slot, screen size word]`.
    pub const HELLO: u8 = 1;
    /// Leave: every window goes.
    pub const BYE: u8 = 2;
    /// `window` = the client's number for it, `arg` = a [`Kind`](super::Kind), `w1` = the size it would like (size word; 0 = whatever the compositor decides), `w2` = parent window
    /// number + 1 (0 = none). A CONFIGURE event follows with the size to draw for.
    pub const CREATE: u8 = 3;
    pub const DESTROY: u8 = 4;
    /// The title is in the scratch area: `arg` bytes of UTF-8.
    pub const SET_TITLE: u8 = 5;
    /// A popup or overlay's place: `w1` = position word (`x | y << 32`, each an `i32`), `w2` = size word. Ignored for apps and the wallpaper (the compositor places them).
    pub const SET_RECT: u8 = 6;
    /// Start a list upload: `arg` = the message's total bytes.
    pub const LIST_BEGIN: u8 = 7;
    /// The next `arg` bytes of the message are in the scratch area.
    pub const LIST_CHUNK: u8 = 8;
    /// The upload is complete: decode it and show it. `arg` = [`COMMIT_FRAME`] or 0. A message the compositor refuses gives `E_INVAL` and the window keeps what it showed.
    pub const LIST_COMMIT: u8 = 9;
    /// A whole list that fits the scratch area, in one request: `arg` = bytes << 8 | flags.
    pub const LIST_ONE: u8 = 10;
    /// Mark (or unmark) a rectangle of the window as glass. `arg` bits 0..8 = the index (`0..MAX_GLASS`), bit 8 = on, bits 16..40 = [`GlassSpec`]'s third word; `w1` = the rectangle
    /// ([`pack_rect`]), `w2` = the spec's first two words ([`GlassSpec::pack`]).
    pub const SET_GLASS: u8 = 11;
    /// Ask for the window to be raised (apps) and focused.
    pub const FOCUS: u8 = 12;
    /// Start uploading an image for the window's lists (`ImageId(arg)`): `w1` = width, `w2` = height. Opaque pixels, 0x00RRGGBB, little-endian words, row after row.
    /// An id that is already there is replaced; a failed upload leaves it as it was.
    pub const IMAGE_BEGIN: u8 = 13;
    /// The next `arg` bytes (a whole number of pixels) of the image are in the scratch area.
    pub const IMAGE_CHUNK: u8 = 14;
    /// The image is complete and can be named in lists. The windows showing it are drawn again.
    pub const IMAGE_COMMIT: u8 = 15;
    /// Forget the image `arg`.
    pub const IMAGE_DROP: u8 = 16;
    /// Keep this window's picture as a layer: `arg` = 1 on, 0 off. A layer window has glass over the rectangle it will fill (`(0, 0, w, h)` of its own, drawn once); when the compositor
    /// can, it keeps the finished picture of that whole rectangle (the glass, the content over it) and shows the part of it the window's size lets through, so a window that grows or shrinks
    /// (a pull-down shade) costs nothing to draw while it moves. What the window shows is then the top left of that picture, cut at the window's size.
    /// With `w1` = a position word and `w2` = a size word the client names the rectangle of the screen the picture covers instead: the window's own coordinates start at its corner, and the window's
    /// rectangle (`SET_RECT`) is only the part of it that shows, any part (a drawer rising from the bottom shows the picture's lower rows).
    /// `arg` bits 8..16 = a radius: the bottom corners of the part that shows are rounded with it (what lies under shows in them) while the part ends above the screen's bottom edge, so a shade
    /// that is pulled down has a rounded lower edge. `arg` bit 16 = slide: the window's rectangle is where the picture *is*, not a part of it that shows: the picture's top left is drawn at the
    /// window's top left (cut at the screen's edge), so a card rises from below the screen with its top first; then the radius rounds all four corners of the window's rectangle (what lies under shows in them).
    pub const SET_LAYER: u8 = 17;
    /// Make a `Home` window a page of a pager (the launcher's pages that slide sideways): `arg & 0xFF` = the page's slot (0 to `PAGE_SLOTS - 1`), `arg` bit 8 = on, `w1` = a position word and `w2` = a size word
    /// naming its home rectangle on the screen (the window's coordinates start at its corner). While a page is *slid* (`SHIFT_PAGE`) the window is not composed: the machine keeps a finished picture of the
    /// page at its home rectangle (made when it is old) and draws it shifted, which costs the processor nothing; a page that is not slid is an ordinary window at its own rectangle.
    pub const SET_PAGE: u8 = 20;
    /// Slide a page: `arg` bit 0 = slid (clear: the page is an ordinary window again), `w1` = how many pixels right of its home rectangle the picture is shown (negative: left; as a 32-bit two's complement).
    pub const SHIFT_PAGE: u8 = 21;
    /// Show a window scaled (an animation that makes a window smaller or larger without drawing it again): `arg` bit 0 = on, `w1` = a position word and `w2` = a size word naming the
    /// rectangle of the screen its picture (what it shows when not scaled) is fitted into; its glass panes are scaled with it. A scaled window gets no touches. Bit 0 clear: as before.
    pub const SET_SCALE: u8 = 22;
    /// Fade a window (its picture, glass and shadows alike): `arg & 0xFF` = how far, 0 not at all, 255 gone (as a window out of sight it still takes its touches).
    /// For a window that comes and goes with an animation of its own (the shell's keyboard sliding up from the bottom).
    pub const SET_FADE: u8 = 38;
    /// Give glass pane `arg & 0xFF` of the window a soft shadow (or take it away): `arg` bit 8 = on, `w1` = [`ShadowSpec::pack`]. The shadow is drawn under the pane, outside it only,
    /// with the pane's corners, wherever the pane shows (scaled with a scaled window); it stays with the index while the pane is cleared and set again.
    pub const SET_SHADOW: u8 = 23;
    /// From a shell client or the Settings app: the screen's brightness. `arg` bit 8 set: make it `arg & 0xFF` percent (0 to 100; 0 is the dimmest that still shows the screen);
    /// from the Settings app, bit 9 set: a step of a finger still on its slider (the shell is told only of the value it ends at, without bit 9); the reply's `w1` is the
    /// brightness as the compositor last set it (100 until somebody sets it). The window argument is ignored.
    pub const BRIGHTNESS: u8 = 24;
    /// From a shell client: ask the lock screen to lock now (it gets the power key's press, as if that had been pressed).
    pub const LOCK: u8 = 18;
    /// From the lock screen client only: is the passphrase (`arg` bytes in the scratch area, at most 128) the logged-in user's? `[0, 0, 0]` yes, `E_LOGIN` no (wrong passphrase, or too many tries in a row: `w1` then = the ticks to wait),
    /// `E_PERM` not the lock screen. Only the compositor's own machine can answer it (the session service), so it may be refused as `E_INVAL` where there is none.
    pub const LOCK_VERIFY: u8 = 19;
    /// From the lock screen client only, while no one is logged in: log in. The scratch area holds the user's name (`arg` bits 0..8 bytes, at most 16) and then the
    /// passphrase (bits 8..16 bytes, at most 128). `[0, 0, 0]` logged in (the desktop starts), `E_LOGIN` no (`w1` the ms to wait before the next try), `E_PERM` not the lock
    /// screen, `E_INVAL` no session service here or somebody is logged in already.
    pub const LOGIN: u8 = 33;
    /// From a shell client or the Settings app (Add user): the window service shows its Add user form (drawn by its own lock screen client: the new user's passphrase never passes
    /// through a program). `[0, 0, 0]`, `E_PERM` not a shell client, `E_INVAL` there is no session service here.
    pub const ADD_USER: u8 = 34;
    /// From the lock screen client only (its Add user form): make an account. The scratch area holds the name (`arg` bits 0..8 bytes, at most 16) and then the passphrase
    /// (bits 8..16 bytes, at most 128). `[0, w1, w2]` made: `w1 w2` the 16 bytes of its recovery key (little-endian words), shown once; `E_EXIST` the name is taken,
    /// `E_PERM` not the lock screen, or the logged-in user is not an administrator; `E_INVAL` a name that is not allowed (lower-case letters, digits, `-` and `_`, a letter
    /// first) or no session service; `E_NOSPC` it could not be made.
    pub const CREATE_USER: u8 = 35;
    /// From a shell client or the Settings app: the accounts, one an ask: `arg` = the index (0, 1, ...) → `[0 | uid << 8 | flags << 16, w1 w2]`, `w1 w2` the name (16 bytes,
    /// NUL padded, little-endian words); flags: bit 0 an administrator, bit 1 logged in now, bit 2 the user whose session this is. `E_NOENT` past the last, `E_PERM` not allowed,
    /// `E_INVAL` no session service here.
    pub const USERS: u8 = 36;
    /// From the Settings app: the Wi-Fi driver's status page (to map, read only) and command page (to map and write; Metallium-networking `metallium_wifi::page`)
    /// are given to it: `[0, the status page's slot, the command page's slot]` in its capability table. `E_NOENT` where the machine has no Wi-Fi, `E_PERM` not Settings.
    pub const WIFI: u8 = 37;
    /// From a shell client (the gesture bar's back swipe): the app in front gets a CLOSE for its window, as Android's back; it decides what that means (the SDK's default: the app goes
    /// to the background). `E_NOENT` when no app is in front. The window argument is ignored.
    pub const BACK: u8 = 25;
    /// From the shell only: what its bars take at the top and the bottom of the screen while an app is in front, `w1` = `size_word(top, bottom)`. App windows still
    /// have the whole screen (the bars lie over them, and the app's glass background reaches under them): each app window is told the bars' heights with its
    /// CONFIGURE ([`app_insets`]) and keeps what matters clear of them. The window argument is ignored.
    pub const SET_INSETS: u8 = 26;
    /// From the shell only (recents): show the app window of the program whose task is `arg` bits 16..40 (its last raised) fitted into a card: `w1` a position word, `w2` a
    /// size word (as `SET_SCALE`; its bits 32..40: how far the app's content (text, symbols drawn as polygons, images) has faded, 0 not at all, 255 gone), its glass with corners of `arg` bits 8..16 pixels and the
    /// panel shadow. `arg` bit 0 clear: that program's card goes; task 0 and bit 0
    /// clear: every card goes. While any card shows, the app in front shows only as its card (if it has one), the home screen not at all, and no app window gets touches.
    pub const SHOW_APP: u8 = 27;
    /// `SHOW_APP`'s task for the home screen's card: the home screen's windows (its page shown and the dock, on the system's glass) fitted into the card as the screen
    /// is; while it shows, they show only there.
    pub const HOME_CARD: u32 = 0xFF_FFFF;
    /// Any client: the system's look ([`Theme`]), `arg` = which half (0 or 1): the reply's `w1`, `w2` are [`Theme::pack`]'s words `2 * arg` and `2 * arg + 1`.
    pub const THEME: u8 = 28;
    /// From the shell or the Settings app: a new look. `arg` = which half, `w1`, `w2` its words (as `THEME`); half 1 puts the whole in use: app windows' glass follows at once, and every
    /// app window is sent a CONFIGURE (an app draws again with the new look).
    pub const SET_THEME: u8 = 29;
    /// Any client, for one of its windows: `arg` bit 0 set, the window has a text field being typed in (it wants the keyboard); clear, not any more. Bits 8..16
    /// say which keyboard ([`InputKind`](crate::InputKind)), bits 16..32 count how often a finger has put the cursor somewhere. The shell is told
    /// whether the keyboard is wanted ([`Event::Input`]): only while that window shows and its program is in front (never in recents).
    pub const INPUT: u8 = 30;
    /// From the shell only (the on-screen keyboard): a key for the window that wants the keyboard, as a hardware key would be (`Event::Key`): `w1` the key code, `w2` bit 0
    /// down, bits 8.. the modifiers. Refused (E_INVAL) while no window wants the keyboard.
    pub const TYPE: u8 = 31;
    /// From the shell, for one of its gesture windows: `arg` bit 0 set, it shows over the home screen too (the handle's strip at the bottom: up from it is recents
    /// from home as well); clear, only while an app is in front (the back strips at the sides).
    pub const GESTURE_HOME: u8 = 32;
    /// Any client, for one of its app windows: `arg` bit 0 set, the window wants the whole screen (a game, a video, a photo): while its program is in front the
    /// shell hides its bars (the status bar and the navigation bar) and the window is told they take nothing ([`app_insets`] 0, 0); a swipe in from the screen's top
    /// or bottom edge shows them over the app for a few seconds. Clear: the bars as usual. Opt-in: an app is never full screen unless it asks. `E_PERM` not an app window.
    pub const SET_FULLSCREEN: u8 = 39;
    /// Any client, for one of its app windows: a **surface**, pixels the app writes straight into memory it shares with the window service (a camera's viewfinder, a
    /// video, a game), shown without being drawn from a list: `arg` bit 0 set, make it `w1` = a size word of pixels (each side 1 to [`MAX_PICTURE`], at most
    /// [`MAX_SURFACE_PIXELS`]) → `[0, the memory's slot in the caller's table, 0]` (asked again at the same size: the same memory); clear, it goes. The memory is
    /// `w * h` words, `0x00RRGGBB`, row after row. Nothing shows until [`SURFACE_SHOW`]. `E_PERM` not an app window, `E_INVAL` a size out of range, `E_NOSPC` no memory.
    pub const SURFACE: u8 = 40;
    /// Show the surface's pixels as they are now: the window service copies them at once (the app may write the next picture as soon as this returns) and shows
    /// them scaled into the rectangle `w1` = a position word, `w2` = a size word (the window's coordinates; size 0: the pixels' own), under what the window's list
    /// draws (leave it see-through there) and over its glass. `arg` bit 0: send FRAME_DONE when it has been shown. `E_NOENT` no surface.
    pub const SURFACE_SHOW: u8 = 41;
    /// Any client, no window: a short buzz of the machine's vibration motor (haptic feedback: a key, a button): `w1` = how long in milliseconds (1 to
    /// [`MAX_VIBRATE_MS`]), `w2` = strength in percent (1 to 100). The window service passes it to the input driver at its next step; a machine without a motor
    /// ignores it. A client without a window is not heard: `E_PERM`.
    pub const VIBRATE: u8 = 42;
    /// From a shell client, for one of its windows (any kind): `arg` bit 0 set: have the compositor copy what it shows, a sixteenth of the pixels (a quarter of the width and
    /// height: every 4th pixel of every 4th row; reading the screen's memory is slow), into shared memory (the reply's `w1` is the slot; `w2` the picture size, `size_word`); clear: stop (the memory goes). The memory holds, in
    /// 32-bit words: `[0]` the number of frames copied so far, `[1]` the time of the last one (milliseconds, wrapping), `[2]` which half it is in (0 or 1), `[3]` width,
    /// `[4]` height, then from word 8 two pictures of `0x00RRGGBB` one after the other. A frame is copied only when the screen changed, at most every `CAPTURE_MIN_MS`, and
    /// the last change is always copied in the end. One capture at a time (`E_EXIST`).
    pub const CAPTURE: u8 = 43;
    /// Any client, no window: the battery and the charger as the input driver last told the window service (asked every two seconds): `[0, w1, w2]`, read with
    /// [`Battery::from_words`]; a machine without a battery answers zeros.
    pub const BATTERY: u8 = 44;
    /// From a shell client, no window: how the app in front stands: `[0, w1, 0]`, `w1` 0 while it has drawn nothing (or none is in front), else its window
    /// in the high half and how many pictures it has had in the low: a change says it has drawn again. The shell keeps the action center up until then.
    pub const APP_SHOWN: u8 = 58;
    /// Move several of the caller's scrolled parts at once, in one request and one frame: `arg` = how many (up to `MAX_LAYER_MOVES`); the session page's scratch holds four words for each:
    /// the window's number, x, y and a size word, as `SET_LAYER` takes them (no rounding, no sliding). `window` = the first of them. Each is checked as `SET_LAYER` checks it.
    pub const SET_LAYERS: u8 = 45;
    pub const MAX_LAYER_MOVES: usize = 32;
    /// From the app in front only: `arg` = 1: the screen keeps the picture it shows until the app releases it (`arg` = 0) or `MAX_HOLD_MS` have passed, so that a change made
    /// of several requests (a new page: its title and the parts that scroll) is seen all at once.
    pub const HOLD: u8 = 46;
    /// From the Settings app only: the machine's "USB control" switch (what a computer on the cable may do). `arg` 0 off, 1 on, 2 asks. Reply: `[0, state, 0]`,
    /// state 0 off, 1 on, `USB_NONE` where the machine has no such switch. `arg` 3, 4, 5: the same for access to the user's files over the cable (MTP: off, on, asks); it is
    /// remembered for each account, and the machine is only told "on" while the session is unlocked. `arg` 6: restart the machine into its boot loader (fastboot),
    /// in a session that is not locked; refused (`E_PERM`) where there is no such cable or behind a lock.
    /// `arg` 7 restarts the machine and 8 switches it off, also only in a session that is not locked. `arg` 9, 10, 11: whether the system log is kept in files (off, on, asks),
    /// for the whole machine and remembered.
    pub const USB_CONTROL: u8 = 47;
    pub const USB_NONE: u8 = 2;
    /// From the Settings app only, in a session that is not locked: the user asks to delete their account. Nothing is deleted by this: the window service shows
    /// its own screen (the lock screen's), which says what goes and asks for the passphrase, and can be cancelled. Reply `[0, 0, 0]`.
    /// `arg` 0: the user's own account; else the uid of another to delete (an administrator's request, for a child's).
    pub const REMOVE_USER: u8 = 48;
    /// From the lock screen only: the passphrase typed at that screen (in the scratch page, `arg` its length, as `LOCK_VERIFY`). Right, the session service deletes
    /// the account of this session (its files, its key, its name) and restarts the machine. Reply as `LOCK_VERIFY`.
    pub const REMOVE_CONFIRM: u8 = 49;
    /// From the Settings app only, in a session that is not locked: end it and go to the sign-in screen (the window service starts again; the machine does not restart). Reply `[0, 0, 0]`.
    pub const SIGN_OUT: u8 = 50;
    /// An app's window changes page: the window service moves the next picture of it in (`arg`: a `TRANSITION_*`), with what lies over it (its parts that
    /// scroll). The program draws the new page as usual and does nothing more. Reply `[0, 0, 0]`.
    pub const TRANSITION: u8 = 51;
    /// From the launcher's home window, as it starts an app, once for each tile on the screen: the tile leaves (turns away on its left edge as it fades) `arg` ms after
    /// the first one was told: `w1` a position word and `w2` a size word naming its place on the screen. The app fades in once every tile is gone; home is whole again
    /// the next time it shows (or after a while, if no app comes). From an overlay of the shell's (its action center) the same, over everything, and the app
    /// fades in once the overlay is gone too. `arg` with [`LEAVE_GO`] set: the last tile, they set off. Reply `[0, 0, 0]`.
    pub const LEAVE_TILE: u8 = 52;
    /// (shell clients only) `w1` = 1: Wi-Fi is connected to a network, 0: not; the lock screen's status bar shows it.
    pub const NET_STATUS: u8 = 53;
    /// (the Settings app only, on a session that is not locked, and for an administrator's session: the session service checks) What a child's account may do:
    /// `arg` = what | the child's uid << 8, `w1 w2` as below. See [`crate::child`].
    pub const CHILD: u8 = 54;
    /// An app, for its own app window: its page is pulled down (`arg` = the row it begins at, and in bits 16 up how far; 0 far: back in place). What is below that
    /// row, and the window's parts that scroll there, show that much lower, black above them; nothing is drawn again. Touches stay where they were.
    pub const PULL: u8 = 55;
    /// For a program's own window: `arg` = 1: the wallpaper, where it lies on the screen, is drawn under this window, so that what the window leaves open is
    /// Magic whatever is behind it (the refresh bar, over its app's page); 0: no longer. Reply `[0, 0, 0]`.
    pub const MAGIC_UNDER: u8 = 56;
    /// The machine's time zone, by its number (`metallium_window::clock::ZONES`). `arg` 0: asks (any client); reply `[0, zone, 0]`. `arg` 1: `w1` is the
    /// new one (the Settings app only, in a session that is not locked): it is kept for the whole machine, and every window is told again, as with a new look.
    pub const TIME_ZONE: u8 = 59;
    /// The time set by hand (the Settings app only, in a session that is not locked). `arg` 0: asks; reply `[0, auto, 0]`, auto 1 while the time comes from
    /// the network. `arg` 1: `w1` = 1 from the network, 0 by hand (the network's is refused from then on, over restarts too). `arg` 2: `w1` = the time, in
    /// seconds since 1970 (UTC), while it is set by hand. The window service has the session service do either.
    pub const TIME_SET: u8 = 60;
    pub const LEAVE_GO: u64 = 1 << 16;
    /// From the right (a page opened), from the left (back to the one before), from below (a dialog, something brought up).
    pub const TRANSITION_FORWARD: u64 = 1;
    pub const TRANSITION_BACK: u64 = 2;
    pub const TRANSITION_RISE: u64 = 3;
    /// The page fades in while it rises a little, over what was there.
    pub const TRANSITION_FADE: u64 = 4;
    pub const MAX_HOLD_MS: u64 = 400;
    /// 96..=99 belong to the program manager.
    /// From a shell client or the Settings app: how long the screen stays on with nobody touching it. `arg` bit 15 set: make it `arg & 0x7FFF` seconds (0: it never
    /// goes off by itself). Reply `[0, seconds, 0]`. The display goes off and the session locks; the power key does the same at once, and brings it back.
    pub const SCREEN_TIMEOUT: u8 = 57;

    pub const MGR_FIRST: u8 = 96;
    /// From the manager only: `arg` = 1 shell client, 2 the launcher, 3 the lock screen, 4 the Settings app (an app that may also use the settings requests: `BRIGHTNESS`,
    /// `SET_THEME`, `ADD_USER`, `USERS`), 0 none; `w1` = the client's number.
    pub const MGR_SET_SHELL: u8 = 97;
    /// From the manager only: which program's app is in front (`w1` = its task, 0 = none: the home screen shows). Only that program's app windows are shown; until the manager
    /// first says, the app window raised last is.
    pub const MGR_SET_FRONT: u8 = 98;
    /// The program manager tells a child's apps (`arg` = the stage: 0 begin, 1 an id, 2 its name, 3 end; `w1 w2` the text), for [`CHILD`].
    pub const MGR_APPS: u8 = 99;
}

/// The battery and the charger (`op::BATTERY`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Battery {
    pub percent: u8,
    /// A supply is plugged in, and the battery takes charge or is full.
    pub plugged: bool,
    pub charging: bool,
    pub full: bool,
    pub millivolts: u16,
    /// Positive: into the battery.
    pub milliamps: i16,
    /// Tenths of a degree Celsius.
    pub temperature: i16,
}

impl Battery {
    /// From the reply's words: `w1` as the input driver's `POWER_STATUS` word 0 (bit 0 a battery, bit 1 plugged, bits 4..8 the state, bits 8..16 the percent),
    /// `w2` millivolts, milliamps and temperature, 16 bits each. `None`: no battery.
    pub fn from_words(w1: u64, w2: u64) -> Option<Battery> {
        let state = w1 >> 4 & 0xF;
        (w1 & 1 != 0).then_some(Battery {
            percent: (w1 >> 8 & 0xFF).min(100) as u8,
            plugged: w1 & 2 != 0,
            charging: state == 1,
            full: state == 3,
            millivolts: w2 as u16,
            milliamps: (w2 >> 16) as u16 as i16,
            temperature: (w2 >> 32) as u16 as i16,
        })
    }
}

/// The longest buzz `op::VIBRATE` plays (haptic feedback, not a ring).
pub const MAX_VIBRATE_MS: u64 = 400;
/// The least time between two frames of a capture (`op::CAPTURE`).
pub const CAPTURE_MIN_MS: u64 = 100;

/// The most pixels a surface (`op::SURFACE`) may have: twice a large phone's screen.
pub const MAX_SURFACE_PIXELS: usize = 6 << 20;

/// `LIST_COMMIT`/`LIST_ONE` flag: send FRAME_DONE when this frame has been shown.
pub const COMMIT_FRAME: u64 = 1;

/// The most pixels of images one window may hold.
pub const MAX_IMAGE_PIXELS: usize = 4 << 20;
pub const E_INVAL: u64 = (-22i64) as u64;
pub const E_PERM: u64 = (-1i64) as u64;
/// A passphrase that is not right.
pub const E_LOGIN: u64 = (-13i64) as u64;
pub const E_NOENT: u64 = (-2i64) as u64;
pub const E_EXIST: u64 = (-17i64) as u64;
pub const E_NOSPC: u64 = (-28i64) as u64;
pub const E_NOSYS: u64 = (-38i64) as u64;

/// What a window is for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Kind {
    /// An application's window: the whole screen, the topmost shown.
    App = 0,
    /// A dialog or menu over an app (shell clients only): a rectangle of its own, above the apps.
    Popup = 1,
    /// Status bar, shade, dock, keyboard (shell clients only): a rectangle of its own, above everything.
    Overlay = 2,
    /// The wallpaper (the launcher or a shell client): the whole screen, below everything.
    Wallpaper = 3,
    /// A piece of the home screen: dock, icons, widgets (the launcher or a shell client). A rectangle of its own above the wallpaper and below the apps; shown only while no app is.
    Home = 4,
    /// The lock screen (the lock screen client only): a rectangle of its own above everything, which takes all input while it has any size.
    Lock = 5,
    /// A gesture area (shell clients only: the gesture bar's handle at the bottom, the back strips at the sides): a rectangle of its own above the apps and the overlays, shown only
    /// while an app is in front. A touch on it does not take the keys from the app.
    Gesture = 6,
    /// The on-screen keyboard (shell clients only): a rectangle of its own above the apps and their menus, below the bars, shown only while an app is in front; no size until its
    /// client gives it one. A touch on it does not take the keys from the app. While it shows, the app's bottom inset is at least the height it was created with.
    Keyboard = 7,
}

impl Kind {
    pub fn from_u8(v: u8) -> Option<Kind> {
        Some(match v {
            0 => Kind::App,
            1 => Kind::Popup,
            2 => Kind::Overlay,
            3 => Kind::Wallpaper,
            4 => Kind::Home,
            5 => Kind::Lock,
            6 => Kind::Gesture,
            7 => Kind::Keyboard,
            _ => return None,
        })
    }
    /// Only a shell client or the launcher may have a window of this kind.
    pub fn system_only(self) -> bool {
        self != Kind::App
    }
    /// Whether a client may have a window of this kind: anyone an app; a shell client every kind (the system's bars and menus, and the home screen when no launcher runs); the launcher the wallpaper and the home screen's pieces.
    pub fn allowed(self, shell: bool, launcher: bool, lockscreen: bool) -> bool {
        match self {
            Kind::App => true,
            Kind::Lock => lockscreen,
            Kind::Home => shell || launcher,
            // (the lock screen has a wallpaper of its own for the login screen, before the launcher's is there; the service shows it only while the launcher has none)
            Kind::Wallpaper => shell || launcher || lockscreen,
            Kind::Popup | Kind::Gesture | Kind::Keyboard => shell,
            // (the launcher's own drawer is an overlay)
            // (and the window service's own lock screen client: its Add user form, and its cover, which lies over the lock window while that is up)
            Kind::Overlay => shell || launcher || lockscreen,
        }
    }
}

/// A request's first word.
/// How many windows a pager can have (their slots are 0 up to this).
pub const PAGE_SLOTS: u8 = 16;

pub fn word0(op: u8, window: u8, arg: u64) -> u64 {
    op as u64 | (window as u64) << 8 | (arg & 0xFF_FFFF_FFFF) << 24
}

/// Take a request's first word apart: `(op, window, arg)`. The window field is 16 bits wide; the compositor refuses numbers over `MAX_WINDOWS`.
pub fn split0(w0: u64) -> (u8, u16, u64) {
    (w0 as u8, ((w0 >> 8) & 0xFFFF) as u16, w0 >> 24)
}

pub fn size_word(w: u32, h: u32) -> u64 {
    (w & 0xFFFF) as u64 | (h as u64 & 0xFFFF) << 16
}

pub fn split_size(w: u64) -> (u32, u32) {
    ((w & 0xFFFF) as u32, ((w >> 16) & 0xFFFF) as u32)
}

pub fn pos_word(x: i32, y: i32) -> u64 {
    x as u32 as u64 | (y as u32 as u64) << 32
}

pub fn split_pos(w: u64) -> (i32, i32) {
    (w as u32 as i32, (w >> 32) as u32 as i32)
}

/// A rectangle in a window's own coordinates in one word: four `i16`.
pub fn pack_rect(x: i32, y: i32, w: i32, h: i32) -> u64 {
    let c = |v: i32| v.clamp(i16::MIN as i32, i16::MAX as i32) as i16 as u16 as u64;
    c(x) | c(y) << 16 | c(w) << 32 | c(h) << 48
}

pub fn unpack_rect(v: u64) -> (i32, i32, i32, i32) {
    let f = |s: u32| (v >> s) as u16 as i16 as i32;
    (f(0), f(16), f(32), f(48))
}

/// The languages of the system's own words (`metallium_window::lang`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Lang {
    #[default]
    En = 0,
    De = 1,
    Fr = 2,
    Es = 3,
    Nl = 4,
}

impl Lang {
    pub const ALL: [Lang; 5] = [Lang::En, Lang::De, Lang::Fr, Lang::Es, Lang::Nl];
    pub fn from_u8(v: u8) -> Lang {
        Lang::ALL.get(v as usize).copied().unwrap_or_default()
    }
    /// Its own name.
    pub fn name(self) -> &'static str {
        ["English", "Deutsch", "Français", "Español", "Nederlands"][self as usize]
    }
}

/// The system's look, which the window service keeps and every app draws with (`metallium_window::ui`): the glass under every app window (the window service puts
/// it there; an app cannot take it away), text on it, and the controls' colours. The default is MetalliumOS's design.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Theme {
    /// The glass: how far it blurs, its tint (`0xRRGGBB`) and how strong, its bright edge.
    pub blur: u8,
    pub tint: u32,
    pub tint_alpha: u8,
    pub edge: u8,
    /// Text and symbols on the glass, and their strengths: primary, secondary, dim, disabled.
    pub ink: u32,
    pub ink_alpha: [u8; 4],
    /// A control at rest, and a card.
    pub control: u32,
    pub card: u32,
    /// How much white goes over a control under the finger (of 255), and a card's corners.
    pub pressed: u8,
    pub card_radius: u8,
    /// Choices of the home screen's that go with the look ([`Theme::NO_DOCK`]).
    pub flags: u8,
    /// Where the particles drift, in steps of [`Theme::DIRECTION_STEP`] degrees clockwise from straight up.
    pub particle_direction: u8,
    /// How fast they drift, in percent of the system's own speed.
    /// In percent, 1 to 250; [`Theme::PARTICLES_STILL`]: they stand still.
    pub particle_speed: u8,
    /// How strong the strongest of them are, in percent of solid.
    pub particle_opacity: u8,
    /// How soft they are, 0 (sharp discs) to 200 (very wide, faint glows).
    pub particle_blur: u8,
    /// How large they are, in percent of the system's own size (kept in steps of [`Theme::SIZE_STEP`]).
    pub particle_size: u16,
    /// The wallpaper's two colours (see [`Theme::rgb`]: a hue in the low 9 bits, how light in the 7 above).
    pub color_a: u16,
    pub color_b: u16,
    /// How far the two colours run into each other (0: pools of their own, 100: all blended), in steps of 2.
    pub wall_smooth: u8,
    /// How fast the pools drift (percent; 0: they stand still), in steps of 10 up to [`Theme::WALL_SPEED_MAX`].
    pub wall_speed: u16,
    /// The language of the system's words ([`Lang`]).
    pub lang: u8,
}

impl Default for Theme {
    fn default() -> Theme {
        Theme { blur: 50, tint: 0x0B1020, tint_alpha: 70, edge: 1, ink: 0xFFFFFF, ink_alpha: [255, 210, 170, 110], control: 0x3B4660, card: 0x2E3850, pressed: 40, card_radius: 28, flags: 0, particle_direction: Theme::PARTICLE_DIRECTION, particle_speed: Theme::PARTICLE_SPEED, particle_opacity: Theme::PARTICLE_OPACITY, particle_blur: Theme::PARTICLE_BLUR, particle_size: Theme::PARTICLE_SIZE, color_a: Theme::COLOR_A, color_b: Theme::COLOR_B, wall_smooth: Theme::WALL_SMOOTH, wall_speed: Theme::WALL_SPEED, lang: 0 }
    }
}

impl Theme {
    /// Four words (two `THEME` replies).
    pub fn pack(&self) -> [u64; 4] {
        let rgb = |c: u32| (c & 0xFF_FFFF) as u64;
        // (no byte is left for the size: its seven bits go where the style and the direction leave theirs unused; 0 there is a look kept before it)
        let size = (self.particle_size / Self::SIZE_STEP).min(127) as u64;
        // (one more than the step, so that 0 is a look kept before there was one; six bits each)
        let smooth = (self.wall_smooth.min(Self::WALL_SMOOTH_MAX) / 2) as u64 + 1;
        let speed = (self.wall_speed.min(Self::WALL_SPEED_MAX) / 10) as u64 + 1;
        [
            self.blur as u64 | rgb(self.tint) << 8 | (self.tint_alpha as u64) << 32 | (self.edge as u64 & 1) << 40 | (self.lang as u64 & 7) << 41 | (smooth & 0xF) << 44 | (Self::HAS_COLORS << 48) | (size & 0xF) << 52 | (self.particle_opacity as u64) << 56,
            // (the blur one more than it is, so that 0 is a look kept before there was one)
            rgb(self.ink) | (u32::from_le_bytes(self.ink_alpha) as u64) << 24 | (self.particle_blur.min(200) as u64 + 1) << 56,
            rgb(self.control) | (self.color_a as u64) << 24 | (self.color_b as u64) << 40 | (smooth >> 4) << 56 | speed << 58,
            rgb(self.card) | (self.pressed as u64) << 24 | (self.card_radius as u64) << 32 | ((self.flags | Self::HAS_SQUARES) as u64) << 40 | (self.particle_direction as u64 & 0x1F) << 48 | (size >> 4) << 53 | (self.particle_speed as u64) << 56,
        ]
    }
    pub fn unpack(w: [u64; 4]) -> Theme {
        let rgb = |v: u64| (v & 0xFF_FFFF) as u32;
        let colored = (w[0] >> 48) & 0xF == Self::HAS_COLORS;
        let (smooth, speed) = (((w[0] >> 44) & 0xF) | ((w[2] >> 56) & 3) << 4, w[2] >> 58);
        Theme {
            blur: w[0] as u8,
            tint: rgb(w[0] >> 8),
            tint_alpha: (w[0] >> 32) as u8,
            edge: (w[0] >> 40) as u8 & 1,
            lang: (w[0] >> 41) as u8 & 7,
            // (a look kept before the wallpaper was two colours has something else in those bits: the system's own)
            color_a: if (w[0] >> 48) & 0xF == Self::HAS_COLORS { (w[2] >> 24) as u16 } else { Self::COLOR_A },
            color_b: if (w[0] >> 48) & 0xF == Self::HAS_COLORS { (w[2] >> 40) as u16 } else { Self::COLOR_B },
            wall_smooth: if colored && smooth != 0 { ((smooth - 1) * 2).min(Self::WALL_SMOOTH_MAX as u64) as u8 } else { Self::WALL_SMOOTH },
            wall_speed: if colored && speed != 0 { ((speed - 1) * 10).min(Self::WALL_SPEED_MAX as u64) as u16 } else { Self::WALL_SPEED },
            ink: rgb(w[1]),
            ink_alpha: ((w[1] >> 24) as u32).to_le_bytes(),
            control: rgb(w[2]),
            card: rgb(w[3]),
            pressed: (w[3] >> 24) as u8,
            card_radius: (w[3] >> 32) as u8,
            // (4 and 8 were switches of the accent color, which is gone)
            flags: (w[3] >> 40) as u8 & !(Self::HAS_SQUARES | 4 | 8),
            particle_direction: ((w[3] >> 48) as u8 & 0x1F) % (360 / Self::DIRECTION_STEP) as u8,
            particle_size: match ((w[0] >> 52) & 0xF | ((w[3] >> 53) & 7) << 4) as u16 {
                0 => Self::PARTICLE_SIZE,
                v => v * Self::SIZE_STEP,
            },
            particle_opacity: match (w[0] >> 56) as u8 {
                0 => Self::PARTICLE_OPACITY,
                v => v,
            },
            particle_blur: match (w[1] >> 56) as u8 {
                0 => Self::PARTICLE_BLUR,
                v => v - 1,
            },
            // (a look kept before there was a speed has none: the system's own)
            particle_speed: match (w[3] >> 56) as u8 {
                0 => Self::PARTICLE_SPEED,
                v => v,
            },
        }
    }
    /// Where a list paints Magic (the page left open to the wallpaper), it fills the place with [`Theme::PLAIN`] this strong (of 255): it cannot be seen,
    /// and tells the window service where Magic is.
    pub const MAGIC_MARK: u8 = 1;
    /// The colour of text and symbols drawn as Magic: the wallpaper shows through their shapes. (The renderer takes it for white; the window service
    /// knows it by its top byte.)
    pub const MAGIC_INK: u32 = 0x01FF_FFFF;
    /// The colour of what is on, or matters most, where there is no wallpaper to show through it.
    pub const PLAIN: u32 = 0x5A5A5A;
    /// A wallpaper colour of `hue` (0 to 359 degrees) and `light` (0 dark and deep, 50 full, 100 pale).
    pub const fn color(hue: u16, light: u8) -> u16 {
        hue % 360 | (if light > 100 { 100 } else { light } as u16) << 9
    }
    /// A wallpaper colour's hue and lightness.
    pub fn hue_light(color: u16) -> (u16, u8) {
        ((color & 0x1FF) % 360, ((color >> 9) as u8).min(100))
    }
    /// A wallpaper colour as `0xRRGGBB`.
    pub fn rgb(color: u16) -> u32 {
        let (hue, light) = Self::hue_light(color);
        let (hue, light) = (hue as u32, light as u32);
        // (the strongest channel and the weakest: up from near black to the full colour, then on toward white)
        let (high, low) = if light <= 50 { (36 + light * 4, 4 + light * 2 / 5) } else { (236 + (light - 50) * 18 / 50, 24 + (light - 50) * 172 / 50) };
        let (part, f) = (hue / 60 % 6, (hue % 60) * (high - low) / 60);
        let (r, g, b) = match part {
            0 => (high, low + f, low),
            1 => (high - f, high, low),
            2 => (low, high, low + f),
            3 => (low, high - f, high),
            4 => (low + f, low, high),
            _ => (high, low, high - f),
        };
        r << 16 | g << 8 | b
    }
    /// The system's own two: a teal blue and a deep rose.
    pub const COLOR_A: u16 = Self::color(197, 40);
    pub const COLOR_B: u16 = Self::color(330, 19);
    /// The system's own smoothness and speed, and the most of each.
    pub const WALL_SMOOTH: u8 = 50;
    pub const WALL_SPEED: u16 = 100;
    pub const WALL_SMOOTH_MAX: u8 = 100;
    pub const WALL_SPEED_MAX: u16 = 500;
    /// In the packed words, where the wallpaper's colours are there.
    const HAS_COLORS: u64 = 0xF;
    /// In the packed `flags` only: the words carry `vibrancy` (never in `flags` itself).
    const HAS_SQUARES: u8 = 0x80;
    /// The glass tint made vibrant: the same hue, more saturated and much lighter (a dark navy tint becomes a clear blue). Buttons and cards are drawn in it, translucent, over the
    /// window's blurred glass, so they read as panes of the same glass in a livelier colour of the panel's own. A grey tint stays grey.
    pub fn vibrant(&self) -> u32 {
        let (r, g, b) = (((self.tint >> 16) & 0xFF) as i32, ((self.tint >> 8) & 0xFF) as i32, (self.tint & 0xFF) as i32);
        let (max, min) = (r.max(g).max(b), r.min(g).min(b));
        let d = max - min;
        let s = if max == 0 { 0 } else { d * 255 / max };
        let h6 = if d == 0 {
            0
        } else if max == r {
            (g - b) * 255 / d
        } else if max == g {
            (b - r) * 255 / d + 2 * 255
        } else {
            (r - g) * 255 / d + 4 * 255
        };
        // (hue in sixths of a turn, each sixth 255 wide)
        let h6 = h6.rem_euclid(6 * 255);
        let s2 = if s < 24 { s } else { (s * 9 / 10 + 30).min(215) };
        let v2 = (max * 2 + 70).clamp(110, 205);
        let (i, f) = (h6 / 255, h6 % 255);
        let (p, q, t) = (v2 * (255 - s2) / 255, v2 * (255 - s2 * f / 255) / 255, v2 * (255 - s2 * (255 - f) / 255) / 255);
        let (r, g, b) = match i {
            0 => (v2, t, p),
            1 => (q, v2, p),
            2 => (p, v2, t),
            3 => (p, q, v2),
            4 => (t, p, v2),
            _ => (v2, p, q),
        };
        // (toned down: two thirds of the way back to the plain control colour, so that it sits with the fields, sliders and switches and only leans toward the glass tint)
        let c = self.control;
        let back = |v: i32, shift: u32| (v * 85 + (((c >> shift) & 0xFF) as i32) * 170) / 255;
        ((back(r, 16) as u32) << 16) | ((back(g, 8) as u32) << 8) | back(b, 0) as u32
    }
    /// A button at rest (colour, transparency of 255) in the vibrant tint, and a card (fainter: it is bigger).
    pub fn control_fill(&self) -> (u32, u32) {
        (self.vibrant(), 150)
    }
    pub fn card_fill(&self) -> (u32, u32) {
        (self.vibrant(), 105)
    }
    /// `fill` as one solid colour, mixed with the glass tint as it would show over it (for pictures that are drawn again at every frame of a pull, where a blended fill costs too much).
    pub fn baked(&self, fill: (u32, u32)) -> u32 {
        let ch = |s: u32| ((((fill.0 >> s) & 0xFF) * fill.1 + ((self.tint >> s) & 0xFF) * (255 - fill.1)) / 255) << s;
        ch(16) | ch(8) | ch(0)
    }
    /// `flags`: the home screen has no dock (its apps are kept, and come back with it).
    pub const NO_DOCK: u8 = 1;
    /// Whether the home screen shows its dock.
    pub fn dock(&self) -> bool {
        self.flags & Self::NO_DOCK == 0
    }
    /// `flags`: text is larger (for who reads it with difficulty).
    pub const LARGE_TEXT: u8 = 32;
    /// The size of text in this look, in percent.
    pub fn text_percent(&self) -> u32 {
        if self.flags & Self::LARGE_TEXT != 0 { 118 } else { 100 }
    }
    /// `flags`: high contrast ([`Theme::effective`]).
    pub const HIGH_CONTRAST: u8 = 64;
    /// The look as it is drawn. With high contrast: white text at full strength, lighter controls, one strong blue behind Magic and nothing drifting in it.
    /// The choices themselves stay as they are, for when it is off again.
    pub fn effective(&self) -> Theme {
        if self.flags & Self::HIGH_CONTRAST == 0 {
            return *self;
        }
        let blue = Self::color(215, 45);
        Theme {
            ink: 0xFFFFFF,
            ink_alpha: [255, 255, 235, 190],
            control: 0x606060,
            card: 0x2A2A2A,
            color_a: blue,
            color_b: blue,
            wall_speed: 0,
            flags: self.flags | Self::NO_PARTICLES,
            ..*self
        }
    }
    /// `flags`: no particles drift through Magic.
    pub const NO_PARTICLES: u8 = 16;
    /// Whether particles drift through Magic.
    pub fn particles(&self) -> bool {
        self.flags & Self::NO_PARTICLES == 0
    }
    /// The particles' speed in the system's own look, and the step of their direction in degrees.
    pub const PARTICLE_SPEED: u8 = 1;
    /// `particle_speed` for 0 % (0 itself is a look kept from before there was a speed).
    pub const PARTICLES_STILL: u8 = 255;
    pub const PARTICLE_OPACITY: u8 = 70;
    /// How soft they are in the system\'s own look.
    pub const PARTICLE_BLUR: u8 = 200;
    /// Their size in the system's own look, and the steps a size is kept in (percent).
    pub const PARTICLE_SIZE: u16 = 600;
    pub const SIZE_STEP: u16 = 5;
    /// Down and to the right (in steps of [`Theme::DIRECTION_STEP`] from straight up).
    pub const PARTICLE_DIRECTION: u8 = 9;
    pub const DIRECTION_STEP: i32 = 15;

    /// The glass in this look, with corners of `radius` (0 square, as an app window's).
    pub fn glass(&self, radius: i32) -> GlassSpec {
        GlassSpec { radius: radius.clamp(0, 255) as u8, blur: self.blur, tint: self.tint, tint_alpha: self.tint_alpha, refract: 0, edge: self.edge, dispersion: 0, specular: 0, clarity: 0 }
    }
}

/// The picture number a window gives its copy of the wallpaper, which it draws where it paints Magic itself (a tile, a slider, a preview, the lock screen's
/// buttons): where a list draws this picture the window service knows there is Magic, and drifts the look's particles over it, clear of text and symbols.
pub const MAGIC_IMAGE: u32 = 0x4D41_4743;

/// The largest picture a window may have either way (pixels): what the GPU takes as a texture. A part of an app that scrolls is drawn as a band at most this high.
pub const MAX_PICTURE: i32 = 4096;

/// How wide a card in recents is on a screen `sw` wide (the app drawer's card is too): the screen less a margin of a 22nd of it on each side.
pub fn recents_card_width(sw: i32) -> i32 {
    sw * 64 / 100
}

/// From a CONFIGURE's `state` of a window that is in a recents card while the card moves (bit 2: the launcher's overlays in the home card, an app's popups in its
/// app's card): how far the card has come from the whole screen to its size in recents, thousandths (`None` if it is not in a card). What it shows can fade with it.
pub fn card_progress(state: u32) -> Option<i32> {
    (state & 4 != 0).then_some(((state >> 16) & 0x3FF) as i32)
}

/// A shell gesture window's CONFIGURE `state` bit: the app in front asked for the whole screen (`op::SET_FULLSCREEN`): the shell hides its bars until a swipe in from an edge.
pub const STATE_FULLSCREEN: u32 = 16;

/// The shell's bars over an app window (top, bottom, in pixels), from its CONFIGURE's `state`.
pub fn app_insets(state: u32) -> (u32, u32) {
    ((state >> 8) & 0xFFF, state >> 20)
}

/// `state` with the bars' heights put in (each at most 4095).
pub fn with_insets(state: u32, top: u32, bottom: u32) -> u32 {
    (state & 0xFF) | top.min(0xFFF) << 8 | bottom.min(0xFFF) << 20
}

/// How a glass region looks (the parameters of `metallium-glass`, in the units it uses). Every field fits a byte on the wire; values are clamped when they are applied.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct GlassSpec {
    pub radius: u8,
    pub blur: u8,
    /// `0xRRGGBB`.
    pub tint: u32,
    pub tint_alpha: u8,
    pub refract: i8,
    pub edge: u8,
    pub dispersion: u8,
    pub specular: u8,
    pub clarity: u8,
}

/// A soft shadow under a glass pane ([`op::SET_SHADOW`]): the pane's shape moved `dx` right and `dy` down, fading out over `spread` pixels past its edge, `alpha` dark (0 to
/// 255) where it is whole. A spread no larger than the move leaves the sides the shadow moved away from without any (light from the top left: a shadow under and to the right).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct ShadowSpec {
    pub spread: u8,
    pub alpha: u8,
    pub dx: i8,
    pub dy: i8,
}

impl ShadowSpec {
    /// The request's `w1`.
    pub fn pack(&self) -> u64 {
        self.spread as u64 | (self.alpha as u64) << 8 | (self.dx as u8 as u64) << 16 | (self.dy as u8 as u64) << 24
    }
    pub fn unpack(bits: u64) -> ShadowSpec {
        ShadowSpec { spread: bits as u8, alpha: (bits >> 8) as u8, dx: (bits >> 16) as u8 as i8, dy: (bits >> 24) as u8 as i8 }
    }
}

impl Default for GlassSpec {
    fn default() -> Self {
        GlassSpec { radius: 24, blur: 18, tint: 0xFFFFFF, tint_alpha: 40, refract: 12, edge: 14, dispersion: 40, specular: 120, clarity: 200 }
    }
}

impl GlassSpec {
    /// The spec in the request's words: `(arg bits, w2)`; the arg bits go to bit 16 of the request's `arg`.
    pub fn pack(&self) -> (u64, u64) {
        let w2 = self.radius as u64 | (self.blur as u64) << 8 | (self.tint as u64 & 0xFF_FFFF) << 16 | (self.tint_alpha as u64) << 40 | (self.refract as u8 as u64) << 48 | (self.edge as u64) << 56;
        let extra = self.dispersion as u64 | (self.specular as u64) << 8 | (self.clarity as u64) << 16;
        (extra, w2)
    }

    pub fn unpack(extra: u64, w2: u64) -> GlassSpec {
        GlassSpec {
            radius: w2 as u8,
            blur: (w2 >> 8) as u8,
            tint: ((w2 >> 16) & 0xFF_FFFF) as u32,
            tint_alpha: (w2 >> 40) as u8,
            refract: (w2 >> 48) as u8 as i8,
            edge: (w2 >> 56) as u8,
            dispersion: extra as u8,
            specular: (extra >> 8) as u8,
            clarity: (extra >> 16) as u8,
        }
    }
}

/// The session page: shared memory, `PAGE_WORDS` 32-bit words.
pub mod session {
    pub const PAGE_WORDS: usize = 1024;
    /// Words written by the compositor: how many events it ever pushed (the client waits on this word).
    pub const SEQ: usize = 0;
    /// Words written by the client: how many events it has read.
    pub const READ: usize = 1;
    /// Events lost to a full ring.
    pub const DROPPED: usize = 2;
    pub const HEADER_WORDS: usize = 16;
    pub const EVENT_WORDS: usize = 8;
    pub const RING_EVENTS: usize = 32;
    pub const RING_START: usize = HEADER_WORDS;
    pub const SCRATCH_START: usize = RING_START + RING_EVENTS * EVENT_WORDS;
    pub const SCRATCH_WORDS: usize = PAGE_WORDS - SCRATCH_START;
    pub const SCRATCH_BYTES: usize = SCRATCH_WORDS * 4;
}

pub mod ev {
    pub const CONFIGURE: u32 = 1;
    pub const POINTER: u32 = 2;
    pub const KEY: u32 = 3;
    pub const FOCUS: u32 = 4;
    pub const CLOSE: u32 = 5;
    pub const FRAME_DONE: u32 = 6;
    pub const INPUT: u32 = 7;
}

/// What is being typed, so that the keyboard suits it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(u8)]
pub enum InputKind {
    /// Ordinary text.
    #[default]
    Text = 0,
    /// A number: a number pad.
    Number = 1,
    /// An email address: `@` at hand.
    Email = 2,
    /// A secret: nothing is suggested or remembered.
    Password = 3,
}

impl InputKind {
    pub fn from_u8(v: u8) -> InputKind {
        match v {
            1 => InputKind::Number,
            2 => InputKind::Email,
            3 => InputKind::Password,
            _ => InputKind::Text,
        }
    }
}

/// Phases of a pointer or finger.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Phase {
    Down = 0,
    Move = 1,
    Up = 2,
    Cancel = 3,
    /// The pointer left a window it was over (no button).
    Hover = 4,
}

/// What the compositor tells a client. Coordinates are in the window's own pixels.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event {
    /// The size to draw for (and what the window is doing: bit 0 shown, bit 1 focused, bit 2 (a home screen window) shown in recents' home card ([`op::HOME_CARD`]),
    /// bit 3 (the lock window) the session is locked: show the lock now (a lock screen started again while it is locked);
    /// for an app window, bits 8..20 and 20..32 the shell's bars at the top and the bottom, [`app_insets`]).
    Configure { window: u8, w: u32, h: u32, state: u32 },
    /// A finger or the mouse: `id` 0 is the mouse, fingers are 1..
    Pointer { window: u8, id: u8, phase: Phase, x: i32, y: i32 },
    Key { window: u8, code: u32, down: bool, mods: u32 },
    Focus { window: u8, gained: bool },
    /// The user asked for the window to close (back gesture, close button): the client decides.
    Close { window: u8 },
    /// The frame committed with `COMMIT_FRAME` has been shown.
    FrameDone { window: u8 },
    /// To the shell: whether an app wants the keyboard now, which one, and the count of cursor moves (`op::INPUT`); not about a window of its own.
    Input { on: bool, kind: InputKind, serial: u16 },
}

impl Event {
    pub fn encode(&self) -> [u32; session::EVENT_WORDS] {
        let mut w = [0u32; session::EVENT_WORDS];
        match *self {
            Event::Configure { window, w: ww, h, state } => {
                w[0] = ev::CONFIGURE;
                w[1] = window as u32;
                w[2] = ww;
                w[3] = h;
                w[4] = state;
            }
            Event::Pointer { window, id, phase, x, y } => {
                w[0] = ev::POINTER;
                w[1] = window as u32;
                w[2] = id as u32 | (phase as u32) << 8;
                w[3] = x as u32;
                w[4] = y as u32;
            }
            Event::Key { window, code, down, mods } => {
                w[0] = ev::KEY;
                w[1] = window as u32;
                w[2] = code;
                w[3] = down as u32;
                w[4] = mods;
            }
            Event::Focus { window, gained } => {
                w[0] = ev::FOCUS;
                w[1] = window as u32;
                w[2] = gained as u32;
            }
            Event::Close { window } => {
                w[0] = ev::CLOSE;
                w[1] = window as u32;
            }
            Event::FrameDone { window } => {
                w[0] = ev::FRAME_DONE;
                w[1] = window as u32;
            }
            Event::Input { on, kind, serial } => {
                w[0] = ev::INPUT;
                w[1] = kind as u32 | (serial as u32) << 8;
                w[2] = on as u32;
            }
        }
        w
    }

    /// An event from words a compositor wrote (a client trusts the compositor, but a torn or unknown event is `None`, never a panic).
    pub fn decode(w: &[u32; session::EVENT_WORDS]) -> Option<Event> {
        // (the one event with no window: its second word is the keyboard's kind and the count of cursor moves, not a window's number)
        if w[0] == ev::INPUT {
            return Some(Event::Input { on: w[2] != 0, kind: InputKind::from_u8(w[1] as u8), serial: (w[1] >> 8) as u16 });
        }
        let window = u8::try_from(w[1]).ok()?;
        Some(match w[0] {
            ev::CONFIGURE => Event::Configure { window, w: w[2], h: w[3], state: w[4] },
            ev::POINTER => Event::Pointer {
                window,
                id: w[2] as u8,
                phase: match (w[2] >> 8) as u8 {
                    0 => Phase::Down,
                    1 => Phase::Move,
                    2 => Phase::Up,
                    3 => Phase::Cancel,
                    4 => Phase::Hover,
                    _ => return None,
                },
                x: w[3] as i32,
                y: w[4] as i32,
            },
            ev::KEY => Event::Key { window, code: w[2], down: w[3] != 0, mods: w[4] },
            ev::FOCUS => Event::Focus { window, gained: w[2] != 0 },
            ev::CLOSE => Event::Close { window },
            ev::FRAME_DONE => Event::FrameDone { window },
            _ => return None,
        })
    }
}

/// The ring in a session page. Whole 32-bit words only: the other side writes the same memory.
pub mod ring {
    use super::{session::*, Event, Phase};

    /// Add an event (the compositor). A full ring drops pointer motion first (`Move`, `Hover`), then the new event; either way the loss is counted. Returns whether it was stored.
    pub fn push(page: &mut [u32], e: &Event) -> bool {
        if page.len() < PAGE_WORDS {
            return false;
        }
        let (seq, read) = (page[SEQ], page[READ]);
        let used = seq.wrapping_sub(read) as usize;
        if used >= RING_EVENTS {
            page[DROPPED] = page[DROPPED].wrapping_add(1);
            // a motion event is replaced by newer motion: drop the newest queued motion rather than the new event if it is not motion
            if matches!(e, Event::Pointer { phase: Phase::Move | Phase::Hover, .. }) {
                return false;
            }
            // find the newest queued motion to overwrite; if there is none, the new event is lost
            for back in 1..=used.min(RING_EVENTS) {
                let at = seq.wrapping_sub(back as u32) as usize % RING_EVENTS;
                let o = RING_START + at * EVENT_WORDS;
                if page[o] == super::ev::POINTER && matches!((page[o + 2] >> 8) as u8, 1 | 4) {
                    page[o..o + EVENT_WORDS].copy_from_slice(&e.encode());
                    return true;
                }
            }
            return false;
        }
        let o = RING_START + (seq as usize % RING_EVENTS) * EVENT_WORDS;
        page[o..o + EVENT_WORDS].copy_from_slice(&e.encode());
        page[SEQ] = seq.wrapping_add(1);
        true
    }

    /// Take the oldest event (the client).
    pub fn pop(page: &mut [u32]) -> Option<Event> {
        loop {
            if page.len() < PAGE_WORDS {
                return None;
            }
            let (seq, read) = (page[SEQ], page[READ]);
            if read == seq {
                return None;
            }
            // (a client that fell more than a ring behind loses the oldest: skip to what is still there)
            let read = if seq.wrapping_sub(read) as usize > RING_EVENTS { seq.wrapping_sub(RING_EVENTS as u32) } else { read };
            let o = RING_START + (read as usize % RING_EVENTS) * EVENT_WORDS;
            let mut w = [0u32; EVENT_WORDS];
            w.copy_from_slice(&page[o..o + EVENT_WORDS]);
            page[READ] = read.wrapping_add(1);
            if let Some(e) = Event::decode(&w) {
                return Some(e);
            }
        }
    }

    /// Put `bytes` at the start of the scratch area (zero-padded to a word); returns how many were stored.
    pub fn scratch_write(page: &mut [u32], bytes: &[u8]) -> usize {
        if page.len() < PAGE_WORDS {
            return 0;
        }
        let n = bytes.len().min(SCRATCH_BYTES);
        for (i, c) in bytes[..n].chunks(4).enumerate() {
            let mut b = [0u8; 4];
            b[..c.len()].copy_from_slice(c);
            page[SCRATCH_START + i] = u32::from_le_bytes(b);
        }
        n
    }

    /// Copy `n` bytes from the start of the scratch area into `out`; returns how many.
    pub fn scratch_read(page: &[u32], n: usize, out: &mut [u8]) -> usize {
        if page.len() < PAGE_WORDS {
            return 0;
        }
        let n = n.min(SCRATCH_BYTES).min(out.len());
        for i in 0..n.div_ceil(4) {
            let b = page[SCRATCH_START + i].to_le_bytes();
            let k = (n - i * 4).min(4);
            out[i * 4..i * 4 + k].copy_from_slice(&b[..k]);
        }
        n
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn accessibility_choices_go_with_the_look_and_leave_its_colours_alone() {
        let t = Theme { flags: Theme::HIGH_CONTRAST | Theme::LARGE_TEXT, lang: Lang::Nl as u8, color_a: Theme::color(10, 20), ..Theme::default() };
        assert_eq!(Theme::unpack(t.pack()), t);
        assert_eq!((t.text_percent(), Theme::default().text_percent()), (118, 100));
        let e = t.effective();
        assert!(e.color_a == e.color_b && !e.particles() && e.ink_alpha[0] == 255);
        assert_eq!(t.color_a, Theme::color(10, 20));
        assert_eq!(Theme::default().effective(), Theme::default());
    }

    #[test]
    fn a_theme_survives_its_words() {
        let t = Theme::default();
        assert_eq!(Theme::unpack(t.pack()), t);
        let u = Theme { particle_direction: 7, particle_speed: 180, particle_opacity: 90, particle_blur: 200, particle_size: 300, blur: 3, tint: 0xABCDEF, tint_alpha: 200, edge: 1, lang: 3, ink: 0x123456, ink_alpha: [1, 2, 3, 4], control: 0xFEDCBA, card: 0x0A0B0C, pressed: 77, card_radius: 99, flags: Theme::NO_DOCK, color_a: Theme::color(10, 20), color_b: Theme::color(200, 90), wall_smooth: 76, wall_speed: 330 };
        assert_eq!(Theme::unpack(u.pack()), u);
        // a look kept before the wallpaper was two colours gets the system's
        let mut old = u.pack();
        old[0] &= !(0xF << 48);
        assert_eq!(Theme::unpack(old), Theme { color_a: Theme::COLOR_A, color_b: Theme::COLOR_B, wall_smooth: Theme::WALL_SMOOTH, wall_speed: Theme::WALL_SPEED, ..u });
        // (both ends of the sliders)
        for (wall_smooth, wall_speed) in [(0, 0), (100, 500)] {
            let v = Theme { wall_smooth, wall_speed, ..u };
            assert_eq!(Theme::unpack(v.pack()), v);
        }
        assert_eq!(t.glass(0).tint_alpha, 70);
    }

    extern crate std;
    use super::*;

    fn all_events() -> [Event; 6] {
        [
            Event::Configure { window: 3, w: 1080, h: 2340, state: 3 },
            Event::Pointer { window: 1, id: 2, phase: Phase::Move, x: -5, y: 700 },
            Event::Key { window: 0, code: 30, down: true, mods: 5 },
            Event::Focus { window: 7, gained: false },
            Event::Close { window: 2 },
            Event::FrameDone { window: 4 },
        ]
    }

    #[test]
    fn events_survive_encoding() {
        for e in all_events() {
            assert_eq!(Event::decode(&e.encode()), Some(e));
        }
        let mut w = [0u32; 8];
        w[0] = 99;
        assert_eq!(Event::decode(&w), None);
        w[0] = ev::POINTER;
        w[2] = 9 << 8;
        assert_eq!(Event::decode(&w), None);
        w[0] = ev::CLOSE;
        w[1] = 1000;
        assert_eq!(Event::decode(&w), None);
    }

    #[test]
    fn the_keyboard_is_asked_for_whatever_the_cursor_has_done() {
        for kind in [InputKind::Text, InputKind::Number, InputKind::Email, InputKind::Password] {
            for serial in [0, 1, 2, 255, 256, u16::MAX] {
                let e = Event::Input { on: true, kind, serial };
                assert_eq!(Event::decode(&e.encode()), Some(e), "{kind:?} {serial}");
            }
        }
    }

    #[test]
    fn words_pack_and_split() {
        assert_eq!(split0(word0(op::SET_GLASS, 5, 0xAB_CDEF)), (op::SET_GLASS, 5, 0xAB_CDEF));
        assert_eq!(split_size(size_word(1080, 2340)), (1080, 2340));
        assert_eq!(split_pos(pos_word(-20, 30)), (-20, 30));
        assert_eq!(unpack_rect(pack_rect(-3, 40, 1000, 7)), (-3, 40, 1000, 7));
        assert_eq!(unpack_rect(pack_rect(100000, -100000, 5, 5)), (i16::MAX as i32, i16::MIN as i32, 5, 5));
    }

    #[test]
    fn glass_spec_roundtrips() {
        for g in [GlassSpec::default(), GlassSpec { radius: 255, blur: 64, tint: 0x123456, tint_alpha: 255, refract: -64, edge: 9, dispersion: 255, specular: 0, clarity: 7 }] {
            let (extra, w2) = g.pack();
            assert!(extra < 1 << 24);
            assert_eq!(GlassSpec::unpack(extra, w2), g);
        }
    }

    #[test]
    fn ring_keeps_order_and_wraps() {
        let mut page = std::vec![0u32; session::PAGE_WORDS];
        assert_eq!(ring::pop(&mut page), None);
        for round in 0..5u32 {
            for i in 0..20u32 {
                assert!(ring::push(&mut page, &Event::Configure { window: 0, w: round, h: i, state: 0 }));
            }
            for i in 0..20u32 {
                assert_eq!(ring::pop(&mut page), Some(Event::Configure { window: 0, w: round, h: i, state: 0 }));
            }
        }
    }

    #[test]
    fn full_ring_drops_motion_first() {
        let mut page = std::vec![0u32; session::PAGE_WORDS];
        let mv = |x| Event::Pointer { window: 0, id: 1, phase: Phase::Move, x, y: 0 };
        for x in 0..session::RING_EVENTS as i32 {
            assert!(ring::push(&mut page, &mv(x)));
        }
        // motion is lost, counted
        assert!(!ring::push(&mut page, &mv(99)));
        assert_eq!(page[session::DROPPED], 1);
        // a key replaces the newest motion
        let key = Event::Key { window: 0, code: 1, down: true, mods: 0 };
        assert!(ring::push(&mut page, &key));
        let mut got = std::vec::Vec::new();
        while let Some(e) = ring::pop(&mut page) {
            got.push(e);
        }
        assert_eq!(got.len(), session::RING_EVENTS);
        assert_eq!(*got.last().unwrap(), key);
        // a ring of keys loses the new key (nothing to overwrite)
        for _ in 0..session::RING_EVENTS {
            assert!(ring::push(&mut page, &key));
        }
        assert!(!ring::push(&mut page, &key));
    }

    #[test]
    fn a_client_far_behind_skips_to_what_is_left() {
        let mut page = std::vec![0u32; session::PAGE_WORDS];
        page[session::SEQ] = 1000;
        page[session::READ] = 3;
        // garbage in the ring decodes to nothing and is skipped without a panic
        assert_eq!(ring::pop(&mut page), None);
        assert_eq!(page[session::READ], 1000);
    }

    #[test]
    fn scratch_roundtrips_odd_lengths() {
        let mut page = std::vec![0u32; session::PAGE_WORDS];
        for n in [0usize, 1, 3, 4, 5, 63, session::SCRATCH_BYTES] {
            let data: std::vec::Vec<u8> = (0..n).map(|i| (i * 7 + 1) as u8).collect();
            assert_eq!(ring::scratch_write(&mut page, &data), n);
            let mut out = std::vec![0u8; n];
            assert_eq!(ring::scratch_read(&page, n, &mut out), n);
            assert_eq!(out, data);
        }
        assert_eq!(ring::scratch_write(&mut page, &std::vec![0u8; session::SCRATCH_BYTES + 100]), session::SCRATCH_BYTES);
    }

    #[test]
    fn kinds() {
        for v in 0..=7 {
            assert_eq!(Kind::from_u8(v).map(|k| k as u8), Some(v));
        }
        assert_eq!(Kind::from_u8(8), None);
        assert!(Kind::Keyboard.allowed(true, false, false) && !Kind::Keyboard.allowed(false, true, true), "only a shell client has the keyboard");
        assert!(Kind::Gesture.allowed(true, false, false) && !Kind::Gesture.allowed(false, true, true), "only a shell client may have gesture areas");
        assert!(Kind::Home.allowed(false, true, false) && Kind::Overlay.allowed(false, true, false) && !Kind::Popup.allowed(false, true, false) && Kind::Overlay.allowed(true, false, false) && Kind::App.allowed(false, false, false));
        assert!(Kind::Lock.allowed(false, false, true) && !Kind::Lock.allowed(true, true, false), "only the lock screen may have the lock window");
        assert!(!Kind::App.system_only() && Kind::Overlay.system_only() && Kind::Wallpaper.system_only() && Kind::Popup.system_only());
    }
}
