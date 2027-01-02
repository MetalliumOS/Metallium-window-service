//! Time for what moves. The toolkit's clock counts ticks of 10 ms and a screen shows a picture every 16.7 ms: a position worked out from ticks alone goes one step in one
//! picture and two in the next, which is seen as a stutter. Every animation, the toolkit's and an application's, asks here ([`crate::ui::Frame::animation`]) and gets a
//! time between the ticks.

use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// The parts a tick is counted in.
const PARTS: u64 = 1000;
/// The time of the picture being drawn, in parts of a tick (0: none read).
static AT: AtomicU64 = AtomicU64::new(0);

/// A picture is about to be drawn: the time is read once for it, so that everything in it is of one moment. (Without the machine's clock, as in tests on another
/// computer, time is whole ticks.)
#[cfg_attr(not(feature = "os"), allow(dead_code))]
pub(crate) fn frame() {
    #[cfg(feature = "os")]
    {
        // (the fine clock starts at an unknown point of the tick count: how far it is ahead is the least seen, which is read just after a tick. `FAR` keeps the
        // sums above nothing)
        const FAR: u64 = 1 << 62;
        static AHEAD: AtomicU64 = AtomicU64::new(u64::MAX);
        static START: metallium_programs::sync::OnceLock<metallium_programs::time::Instant> = metallium_programs::sync::OnceLock::new();
        let start = START.get_or_init(metallium_programs::time::Instant::now);
        let ticks = metallium_programs::ticks();
        let fine = FAR + start.elapsed().as_nanos() as u64 / (10_000_000 / PARTS);
        let ahead = fine - ticks * PARTS;
        set(fine - AHEAD.fetch_min(ahead, Relaxed).min(ahead));
    }
}

#[cfg_attr(not(feature = "os"), allow(dead_code))]
pub(crate) fn set(at: u64) {
    AT.store(at, Relaxed);
}

/// The time at tick `now`, in parts of a tick: the picture's, when it is of about that tick.
fn fine(now: u64) -> u64 {
    let (at, whole) = (AT.load(Relaxed), now.saturating_mul(PARTS));
    if at >= whole && at - whole < 3 * PARTS {
        at
    } else {
        whole
    }
}

/// How far past tick `now` the picture being drawn is (0 to 999 of a tick).
pub(crate) fn past(now: u64) -> i32 {
    (fine(now) - now.saturating_mul(PARTS)).min(PARTS - 1) as i32
}

/// How far along (0 to 1000) something begun at tick `since` and `ticks` long is, in the picture drawn at tick `now`.
pub fn progress(now: u64, since: u64, ticks: u64) -> i32 {
    (fine(now).saturating_sub(since.saturating_mul(PARTS)) / ticks.max(1)).min(1000) as i32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scroll::Scroll;
    use metallium_draw::Rect;
    use metallium_window_proto::Phase;

    // (one test, with ticks no other test comes near: the picture's time is the program's)
    #[test]
    fn what_moves_goes_on_between_the_ticks() {
        const T: u64 = 7_000_000;
        assert_eq!(progress(T, T - 10, 20), 500, "whole ticks with no time read");
        set(T * PARTS + 500);
        assert_eq!(progress(T, T - 10, 20), 525);
        assert_eq!(progress(T, T - 30, 20), 1000);
        assert_eq!((past(T), past(T + 1)), (500, 0));

        // a flick: between two ticks the content is between where it is at them
        let r = Rect::new(0, 0, 500, 1000);
        let mut s = Scroll::new();
        s.set_bounds(1000, 50_000);
        s.pointer(r, 1, Phase::Down, 100, 900, T);
        s.pointer(r, 1, Phase::Move, 100, 700, T + 2);
        s.pointer(r, 1, Phase::Move, 100, 400, T + 4);
        s.pointer(r, 1, Phase::Up, 100, 400, T + 4);
        s.update(T + 5);
        set((T + 5) * PARTS);
        let at_tick = s.offset();
        set((T + 5) * PARTS + 500);
        let between = s.offset();
        s.update(T + 6);
        set((T + 6) * PARTS);
        assert!(at_tick < between && between < s.offset(), "{at_tick} {between} {}", s.offset());
        // a finger that stops it finds it where it was seen
        set((T + 6) * PARTS + 500);
        let seen = s.offset();
        s.pointer(r, 2, Phase::Down, 100, 500, T + 6);
        assert_eq!(s.offset(), seen);
        set(0);
    }
}
