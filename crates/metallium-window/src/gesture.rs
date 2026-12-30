//! The app window's own gestures (`os::app`): a pull down refreshes the app, a quick swipe left or right is the app's to use (`View::swipe`).

/// Which way a finger swiped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Swipe {
    Left,
    Right,
}

/// How far a finger pulls down to refresh, how far it goes sideways to swipe (pixels), and how quick a swipe is at most (ticks of 10 ms).
pub const PULL: i32 = 300;
pub const SWIPE: i32 = 220;
pub const SWIPE_TICKS: u64 = 60;

/// How far a pull has come (of 1000), from a finger moved by (`dx`, `dy`) since it went down. 0: not a pull (not downward enough).
pub fn pull(dx: i32, dy: i32) -> u32 {
    if dy <= 24 || dy < dx.abs() * 2 {
        return 0;
    }
    (dy * 1000 / PULL).min(1000) as u32
}

/// The swipe a finger made that lifted `dx`, `dy` from where it went down, `ticks` after.
pub fn swipe(dx: i32, dy: i32, ticks: u64) -> Option<Swipe> {
    if dx.abs() < SWIPE || dx.abs() < dy.abs() * 2 || ticks > SWIPE_TICKS {
        return None;
    }
    Some(if dx < 0 { Swipe::Left } else { Swipe::Right })
}
