#![no_std]
#![no_main]
// Net test: checks the phone's network from the app's side, once at the start, and shows (and logs, as `[netprobe]`) what each step did: the address from DHCP, a ping to the
// gateway, a name lookup, a plain HTTP request, HTTPS requests the certificate check must accept, and HTTPS requests it must refuse (expired, self-signed, wrong name).
extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use metallium_draw::FaceId;
use metallium_programs::app::*;
use metallium_programs::async_rt;
use metallium_programs::io::{Read, Write};
use metallium_programs::net::*;
use metallium_programs::permissions::{self, Answer, Permission};
use metallium_programs::sync::Mutex;
use metallium_programs::time::{Duration, Instant};
use metallium_programs::tls::TlsStream;
use metallium_programs::*;
use metallium_window::os::app::{self, AppWindow, View};
use metallium_window::ui::{Frame, Ink};

#[derive(Default)]
struct Report {
    lines: Vec<String>,
    done: bool,
}

type Shared = Arc<Mutex<Report>>;

fn say(r: &Shared, line: String) {
    println!("[netprobe] {line}");
    r.lock().lines.push(line);
}

/// A GET over TLS (or plain HTTP): the status line, the bytes read (at most `LIMIT`) and the time it took.
const LIMIT: usize = 300_000;

fn get(host: &str, path: &str, tls: bool) -> Result<(String, usize, u64), String> {
    let t0 = Instant::now();
    let request = format!("GET {path} HTTP/1.0\r\nHost: {host}\r\nUser-Agent: metallium-os\r\nConnection: close\r\n\r\n");
    let mut body: Vec<u8> = Vec::new();
    let mut buf = [0u8; 2000];
    if tls {
        let mut s = TlsStream::connect(host, 443, Duration::from_secs(20)).map_err(|e| format!("{e}"))?;
        s.write_all(request.as_bytes()).map_err(|e| format!("write: {e}"))?;
        s.set_read_timeout(Some(Duration::from_secs(20)));
        while body.len() < LIMIT {
            match s.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => body.extend_from_slice(&buf[..n]),
                Err(e) => {
                    if body.is_empty() {
                        return Err(format!("read: {e}"));
                    }
                    break;
                }
            }
        }
        s.close();
    } else {
        let addrs = lookup_host(host).map_err(|e| format!("lookup: {e}"))?;
        let a = *addrs.first().ok_or_else(|| String::from("no address"))?;
        let mut s = TcpStream::connect_timeout(SocketAddr::new(a, 80), Duration::from_secs(10)).map_err(|e| format!("connect {a}: {e}"))?;
        s.write_all(request.as_bytes()).map_err(|e| format!("write: {e}"))?;
        s.set_read_timeout(Some(Duration::from_secs(20)));
        while body.len() < LIMIT {
            match s.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => body.extend_from_slice(&buf[..n]),
                Err(e) => {
                    if body.is_empty() {
                        return Err(format!("read: {e}"));
                    }
                    break;
                }
            }
        }
    }
    let first = body.split(|&b| b == b'\r').next().unwrap_or(&[]);
    Ok((String::from_utf8_lossy(first).into_owned(), body.len(), t0.elapsed().as_millis() as u64))
}

fn run(r: Shared) {
    let cfg = match wait_for_address(Duration::from_secs(15)) {
        Ok(c) => c,
        Err(e) => {
            say(&r, format!("FAIL: no address: {e}"));
            r.lock().done = true;
            return;
        }
    };
    say(&r, format!("ok: address {}, gateway {}", cfg.addr, cfg.gateway.map_or(String::from("-"), |g| format!("{g}"))));
    if let Some(gw) = cfg.gateway {
        match ping(gw, b"metallium os", Duration::from_secs(2)) {
            Ok(rtt) => say(&r, format!("ok: ping {gw}: {} ms", rtt.as_millis())),
            Err(e) => say(&r, format!("FAIL: ping {gw}: {e}")),
        }
    }
    match lookup_host("example.com") {
        Ok(a) => say(&r, format!("ok: example.com is {}", a.first().map_or(String::from("?"), |a| format!("{a}")))),
        Err(e) => say(&r, format!("FAIL: lookup example.com: {e}")),
    }
    // (what must work)
    for (label, host, path, tls) in [
        ("http", "example.com", "/", false),
        ("https", "example.com", "/", true),
        ("https", "www.wikipedia.org", "/", true),
        ("https", "www.google.com", "/", true),
    ] {
        match get(host, path, tls) {
            Ok((status, n, ms)) => say(&r, format!("ok: {label} {host}: {status}, {n} bytes in {ms} ms")),
            Err(e) => say(&r, format!("FAIL: {label} {host}: {e}")),
        }
    }
    // (what the certificate check must refuse)
    for (host, why) in [("expired.badssl.com", "expired"), ("self-signed.badssl.com", "self-signed"), ("wrong.host.badssl.com", "wrong name"), ("untrusted-root.badssl.com", "untrusted root")] {
        match get(host, "/", true) {
            Ok((status, ..)) => say(&r, format!("FAIL: {why} certificate ({host}) was accepted: {status}")),
            Err(e) => say(&r, format!("ok: {why} certificate refused: {e}")),
        }
    }
    say(&r, String::from("done"));
    r.lock().done = true;
}

struct NetView {
    report: Shared,
}

impl View for NetView {
    fn draw(&mut self, f: &mut Frame) {
        let c = f.content();
        let gap = (c.w / 24).max(8);
        let step = 64;
        let rep = self.report.lock();
        let rows = ((c.h - 2 * gap) / step).max(1) as usize;
        let from = rep.lines.len().saturating_sub(rows);
        f.text(c.x + gap, c.y + gap, FaceId::Large, Ink::Primary, if rep.done { "Net test: done" } else { "Net test: running..." });
        for (i, l) in rep.lines[from..].iter().enumerate() {
            let ink = if l.starts_with("FAIL") { Ink::Dim } else { Ink::Primary };
            f.text(c.x + gap, c.y + gap + 90 + i as i32 * step, FaceId::Body, ink, l);
        }
    }

    fn animating(&self, _now: u64) -> bool {
        !self.report.lock().done
    }
}

#[derive(Default)]
struct NetTest {
    win: Option<AppWindow>,
}

impl UIAbility for NetTest {
    fn on_create(&mut self, ctx: &AppContext) {
        println!("[netprobe] started");
        let report: Shared = Arc::new(Mutex::new(Report::default()));
        // (the permission is asked for from this task: the program manager knows the app by it, not by its threads; "allow" starts the app again with the network)
        let r = report.clone();
        ctx.spawn(async move {
            loop {
                match permissions::request(Permission::Network) {
                    Answer::Allowed => break,
                    Answer::Asking => async_rt::sleep(30).await,
                    Answer::Refused => {
                        say(&r, String::from("FAIL: the network was refused (Settings, Apps, Net test)"));
                        r.lock().done = true;
                        return;
                    }
                }
            }
            thread::spawn(move || run(r));
        });
        self.win = Some(app::open(ctx, "Net test", NetView { report }));
    }
}

metallium_app!(NetTest);
