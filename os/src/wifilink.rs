//! The Wi-Fi driver's pages and the networks kept for later, shared by Settings (which joins networks and saves them) and the system UI (which joins a saved one
//! again after a boot). Both include it with `#[path = "../wifilink.rs"] mod wifilink;`.
//!
//! The file is in Settings' own folder, which other apps cannot read (the system UI may read every file): per network its name and passphrase.

use alloc::vec::Vec;
use metallium_programs::*;
use metallium_wifi::page::{self as wp, Failure, State as WState};
use metallium_window::os::Windows;

/// The file as Settings names it (its own folder is all of `/data` to it) and as the system UI does.
pub const SETTINGS_FILE: &str = "/data/wifi-saved";
pub const SHELL_FILE: &str = "/data/programdata/settings/wifi-saved";
const MOST: usize = 8;

/// A network kept for later.
pub struct Saved {
    pub ssid: Vec<u8>,
    pub pass: Vec<u8>,
}

/// The kept networks, the last joined first.
pub fn saved(file: &str) -> Vec<Saved> {
    let data = fs::read(file).unwrap_or_default();
    let mut at = data.as_slice();
    let mut out = Vec::new();
    while let [s, p, rest @ ..] = at {
        let (s, p) = (*s as usize, *p as usize);
        if s == 0 || s > 32 || p > wp::MAX_PASS || rest.len() < s + p {
            break;
        }
        out.push(Saved { ssid: rest[..s].to_vec(), pass: rest[s..s + p].to_vec() });
        at = &rest[s + p..];
    }
    out
}

fn write(file: &str, list: &[Saved]) {
    let mut out = Vec::new();
    for n in list.iter().take(MOST) {
        out.extend_from_slice(&[n.ssid.len() as u8, n.pass.len() as u8]);
        out.extend_from_slice(&n.ssid);
        out.extend_from_slice(&n.pass);
    }
    if fs::write(file, &out).is_err() {
        println!("[wifi] the network could not be saved");
    }
}

fn keep(file: &str, n: Saved) {
    let mut list = saved(file);
    list.retain(|o| o.ssid != n.ssid);
    list.insert(0, n);
    write(file, &list);
    println!("[wifi] network saved for later");
}

fn forget(file: &str, ssid: &[u8]) {
    let mut list = saved(file);
    let had = list.len();
    list.retain(|o| o.ssid != ssid);
    if list.len() != had {
        write(file, &list);
        println!("[wifi] network forgotten");
    }
}

/// The Wi-Fi driver's two pages, mapped (`metallium_wifi::page`): what it says, read every 300 ms by a task of the app, and the page commands are written to.
pub struct WifiLink {
    status: usize,
    cmd: usize,
    /// The status page's sequence word as last read, and what it said then.
    seq: u32,
    pub now: wp::Status,
    /// Whether the driver has said anything yet.
    pub heard: bool,
    /// The network being joined, kept until the driver says how it went: saved for later once connected.
    pending: Option<(u32, Saved)>,
}

impl WifiLink {
    /// The pages from the window service (`None`: no Wi-Fi here, or not yet allowed).
    pub fn open(sys: Windows) -> Result<WifiLink, bool> {
        let (st, cmd) = sys.wifi().map_err(|e| e.0 == metallium_window::proto::E_NOENT as i64)?;
        let (sv, cv) = (map_anywhere(st, false), map_anywhere(cmd, true));
        if sv <= 0 || cv <= 0 {
            println!("[wifi] the Wi-Fi pages could not be mapped ({sv}, {cv})");
            return Err(true);
        }
        let mut l = WifiLink { status: sv as usize, cmd: cv as usize, seq: u32::MAX, now: wp::Status::default(), heard: false, pending: None };
        l.read();
        Ok(l)
    }

    /// Read the status page again (whole, between two equal even sequence words); true if it changed.
    pub fn read(&mut self) -> bool {
        let mut buf = alloc::vec![0u8; wp::PAGE];
        for _ in 0..16 {
            // SAFETY: the status page is mapped at `status`, `wp::PAGE` bytes, read only
            let seq = |at: usize| unsafe { core::ptr::read_volatile((at + wp::SEQ_AT) as *const u32) };
            let a = seq(self.status);
            if a & 1 != 0 {
                continue;
            }
            if a == self.seq {
                return false;
            }
            for (i, chunk) in buf.chunks_exact_mut(8).enumerate() {
                // SAFETY: as above
                let v = unsafe { core::ptr::read_volatile((self.status + 8 * i) as *const u64) };
                chunk.copy_from_slice(&v.to_le_bytes());
            }
            if seq(self.status) == a {
                self.seq = a;
                if let Some(s) = wp::decode_status(&buf) {
                    self.now = s;
                    self.heard = true;
                }
                self.settle();
                return true;
            }
        }
        false
    }

    /// Write a command (its number last: the driver takes a new number as a new command). The page's copy of a passphrase is the driver's to wipe.
    pub fn send(&mut self, mut c: wp::Command) {
        // (the number follows the one on the page: Settings and the system UI both write commands)
        // SAFETY: the command page is mapped at `cmd`; its first word is the last command's number
        c.seq = unsafe { core::ptr::read_volatile(self.cmd as *const u32) }.wrapping_add(1);
        match c.op {
            wp::Op::Connect => self.pending = Some((c.seq, Saved { ssid: c.ssid().to_vec(), pass: c.pass().to_vec() })),
            // (leaving a network by hand: it is not joined again by itself)
            wp::Op::Disconnect => {
                if let Some(n) = self.now.joined.and_then(|j| self.now.nets().get(j as usize).copied()) {
                    forget(SETTINGS_FILE, n.ssid());
                }
            }
            _ => {}
        }
        let mut page = alloc::vec![0u8; wp::PAGE];
        wp::encode_command(&c, &mut page);
        for i in (4..wp::NETS_AT + wp::MAX_PASS + 48).rev() {
            // SAFETY: the command page is mapped writable at `cmd`, `wp::PAGE` bytes
            unsafe { core::ptr::write_volatile((self.cmd + i) as *mut u8, page[i]) };
        }
        // SAFETY: as above; the number last
        unsafe { core::ptr::write_volatile(self.cmd as *mut u32, c.seq) };
        page.fill(0);
        c.wipe();
    }

    /// The join that was asked for has been answered: keep the network if it worked.
    fn settle(&mut self) {
        let Some((seq, _)) = self.pending else { return };
        if self.now.done != seq {
            return;
        }
        match self.now.state {
            WState::Connected => {
                if let Some((_, n)) = self.pending.take() {
                    keep(SETTINGS_FILE, n);
                }
            }
            WState::Idle if self.now.failure != Failure::None => self.pending = None,
            _ => {}
        }
    }
}

