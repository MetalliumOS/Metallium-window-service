//! Which apps have been out of sight long enough for their memory to be compressed.
//!
//! An app that is not on the screen (not in front, not a card in recents) is idle as far as the user is concerned, and most of what it holds in memory is cold. After
//! [`AFTER_MS`] out of sight the window service asks the kernel to push the app's pages into the compressed swap store (about a third of their size), and again every
//! [`AGAIN_MS`] while it stays hidden (what it touched meanwhile is cold again). The app is not stopped and nothing is lost: a page it touches comes back by itself
//! (a fault), so a hidden app that keeps working just brings back what it needs. Showing the app again forgets the count.
use alloc::vec::Vec;

/// How long an app is out of sight before its memory is compressed the first time, and how long before the next time.
pub const AFTER_MS: u64 = 30_000;
pub const AGAIN_MS: u64 = 120_000;

#[derive(Clone, Copy)]
struct Hidden {
    client: u32,
    /// Since when it has been out of sight, and when it was last compressed (0: not yet).
    since: u64,
    last: u64,
}

#[derive(Default)]
pub struct Hibernate {
    hidden: Vec<Hidden>,
}

impl Hibernate {
    pub fn new() -> Hibernate {
        Hibernate::default()
    }

    /// `apps`: every app (its client's task) and whether any of its windows is on the screen. The clients whose memory is to be compressed now.
    pub fn step(&mut self, now: u64, apps: &[(u32, bool)]) -> Vec<u32> {
        // (an app that is shown again, or gone, is forgotten)
        self.hidden.retain(|h| apps.iter().any(|&(c, shown)| c == h.client && !shown));
        let mut due = Vec::new();
        for &(client, shown) in apps {
            if shown {
                continue;
            }
            match self.hidden.iter_mut().find(|h| h.client == client) {
                None => self.hidden.push(Hidden { client, since: now, last: 0 }),
                Some(h) => {
                    let ready = if h.last == 0 { now.saturating_sub(h.since) >= AFTER_MS } else { now.saturating_sub(h.last) >= AGAIN_MS };
                    if ready {
                        h.last = now.max(1);
                        due.push(client);
                    }
                }
            }
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_out_of_sight_for_a_while_is_compressed_then_again_later() {
        let mut h = Hibernate::new();
        assert!(h.step(1_000, &[(7, false), (8, true)]).is_empty(), "just hidden");
        assert!(h.step(1_000 + AFTER_MS - 1, &[(7, false), (8, true)]).is_empty());
        assert_eq!(h.step(1_000 + AFTER_MS, &[(7, false), (8, true)]), [7], "only the hidden one");
        assert!(h.step(1_000 + AFTER_MS + 5, &[(7, false)]).is_empty(), "not again at once");
        assert_eq!(h.step(1_000 + AFTER_MS + AGAIN_MS, &[(7, false)]), [7]);
    }

    #[test]
    fn showing_an_app_again_starts_the_count_over() {
        let mut h = Hibernate::new();
        h.step(0, &[(3, false)]);
        h.step(AFTER_MS - 10, &[(3, true)]);
        assert!(h.step(AFTER_MS + 10, &[(3, false)]).is_empty(), "hidden again just now");
        assert_eq!(h.step(2 * AFTER_MS + 10, &[(3, false)]), [3]);
    }

    #[test]
    fn an_app_that_ended_is_forgotten() {
        let mut h = Hibernate::new();
        h.step(0, &[(3, false)]);
        h.step(10, &[]);
        assert!(h.step(AFTER_MS + 20, &[(3, false)]).is_empty(), "it is a new app with the same number");
    }
}
