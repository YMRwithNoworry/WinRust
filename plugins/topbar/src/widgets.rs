//! topbar: widgets: the built-in processor, memory and network ones (#205, #507) and the mods'. The `widget` blocks of the mods run in rs-launcher (with the user's normal rights, never in this
//! elevated bar); their texts arrive in %LOCALAPPDATA%\WinRust\widgets.txt, one per line, rewritten only when one
//! changes. They sit as small pills between the tray icons and the system group. Not on a side bar: text does not fit.
use super::*;
use std::{sync::Mutex, time::Instant};

static TEXTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static STAMP: Mutex<Option<std::time::SystemTime>> = Mutex::new(None);

fn file() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|a| PathBuf::from(a).join(r"WinRust\widgets.txt"))
}

static OWN: Mutex<Vec<String>> = Mutex::new(Vec::new()); // the built-in ones, left of the mods'
static TIMES: Mutex<(u64, u64)> = Mutex::new((0, 0)); // (idle, total) processor time at the last look

#[derive(Clone, Copy)]
struct NetSample {
    rx: u64,
    tx: u64,
    at: Instant,
}

static NET: Mutex<Option<NetSample>> = Mutex::new(None);

/// Percent busy between two (idle, total) readings.
fn busy(was: (u64, u64), now: (u64, u64)) -> u64 {
    let (idle, total) = (now.0.saturating_sub(was.0), now.1.saturating_sub(was.1));
    if total == 0 { 0 } else { (total.saturating_sub(idle) * 100 + total / 2) / total }
}

/// Received and sent octets across up, physical, non-loopback interfaces.
fn network_counters() -> Option<(u64, u64)> {
    use windows_sys::Win32::{
        Foundation::ERROR_SUCCESS,
        NetworkManagement::{
            IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2, IF_TYPE_SOFTWARE_LOOPBACK},
            Ndis::IfOperStatusUp,
        },
    };
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    if unsafe { GetIfTable2(&mut table) } != ERROR_SUCCESS || table.is_null() {
        return None;
    }
    let (mut rx, mut tx) = (0u128, 0u128);
    unsafe {
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
        for row in rows {
            if row.InterfaceAndOperStatusFlags._bitfield & 1 != 0 && row.OperStatus == IfOperStatusUp && row.Type != IF_TYPE_SOFTWARE_LOOPBACK {
                rx += row.InOctets as u128;
                tx += row.OutOctets as u128;
            }
        }
        FreeMibTable(table as _);
    }
    Some((rx.min(u64::MAX as u128) as u64, tx.min(u64::MAX as u128) as u64))
}

/// Bytes per second between two aggregate counter readings. A counter reset counts as zero for that direction.
fn rates(prev: Option<(u64, u64)>, cur: (u64, u64), secs: f64) -> (f64, f64) {
    let Some((prev_rx, prev_tx)) = prev else { return (0.0, 0.0) };
    if !secs.is_finite() || secs <= 0.0 {
        return (0.0, 0.0);
    }
    let rate = |now: u64, was: u64| now.checked_sub(was).map_or(0.0, |d| d as f64 / secs);
    (rate(cur.0, prev_rx), rate(cur.1, prev_tx))
}

const RATE_UNITS: [&str; 5] = ["B/s", "KB/s", "MB/s", "GB/s", "TB/s"];

fn format_rate(bytes: f64) -> String {
    let mut v = if bytes.is_finite() && bytes > 0.0 { bytes } else { 0.0 };
    let mut unit = 0;
    while v >= 999.5 && unit < RATE_UNITS.len() - 1 {
        v /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{v:.0} {}", RATE_UNITS[unit])
    } else if v < 9.995 {
        format!("{v:.2} {}", RATE_UNITS[unit])
    } else if v < 99.95 {
        format!("{v:.1} {}", RATE_UNITS[unit])
    } else {
        format!("{v:.0} {}", RATE_UNITS[unit])
    }
}

fn network_speed() -> (f64, f64) {
    let Some((rx, tx)) = network_counters() else {
        *NET.lock().unwrap() = None;
        return (0.0, 0.0);
    };
    let now = Instant::now();
    let mut state = NET.lock().unwrap();
    let previous = *state;
    let speed = rates(previous.map(|s| (s.rx, s.tx)), (rx, tx), previous.map_or(0.0, |s| now.saturating_duration_since(s.at).as_secs_f64()));
    *state = Some(NetSample { rx, tx, at: now });
    speed
}

fn network_text() -> String {
    let (down, up) = network_speed();
    format!("↓ {}  ↑ {}", format_rate(down), format_rate(up))
}

fn own() -> Vec<String> {
    use windows_sys::Win32::System::{SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX}, Threading::GetSystemTimes};
    let mut v = Vec::new();
    if crate::opt(Opt::CpuWidget) != 0 {
        let mut t: [FILETIME; 3] = unsafe { zeroed() };
        let [idle, kernel, user] = &mut t;
        unsafe { GetSystemTimes(idle, kernel, user) };
        let n = |f: &FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
        let now = (n(&t[0]), n(&t[1]) + n(&t[2])); // kernel time includes the idle time
        let was = std::mem::replace(&mut *TIMES.lock().unwrap(), now);
        v.push(format!("CPU {}%", busy(was, now)));
    }
    if crate::opt(Opt::MemWidget) != 0 {
        let mut m: MEMORYSTATUSEX = unsafe { zeroed() };
        m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        unsafe { GlobalMemoryStatusEx(&mut m) };
        v.push(format!("RAM {}%", m.dwMemoryLoad));
    }
    if crate::opt(Opt::NetWidget) != 0 {
        v.push(network_text());
    } else {
        *NET.lock().unwrap() = None;
    }
    v
}

fn texts() -> Vec<String> {
    let mut v = OWN.lock().unwrap().clone();
    v.extend(TEXTS.lock().unwrap().iter().cloned());
    v
}

/// Once a second: true when a widget's text changed.
pub(crate) fn poll() -> bool {
    let new = own();
    let changed = std::mem::replace(&mut *OWN.lock().unwrap(), new.clone()) != new;
    poll_mods() | changed
}

/// Reads the file again when it changed; true when the texts did.
fn poll_mods() -> bool {
    let Some(f) = file() else { return false };
    let stamp = std::fs::metadata(&f).and_then(|m| m.modified()).ok();
    if *STAMP.lock().unwrap() == stamp {
        return false;
    }
    *STAMP.lock().unwrap() = stamp;
    let new = parse(&std::fs::read_to_string(&f).unwrap_or_default());
    let mut t = TEXTS.lock().unwrap();
    let changed = *t != new;
    *t = new;
    changed
}

/// At most 6 widgets of at most 40 characters: a mod must not push the tray off the bar.
fn parse(s: &str) -> Vec<String> {
    s.lines().map(str::trim).filter(|l| !l.is_empty()).map(|l| l.chars().take(40).collect()).take(6).collect()
}

const PAD: i32 = 10; // inside a pill, each side
const GAP: i32 = 4;

/// Built-in network pills keep the width of their widest formatted value, so a changing speed never resizes the bar.
fn measure_text(s: &str) -> &str {
    if s.starts_with("↓ ") && s.contains("  ↑ ") { "↓ 99.9 KB/s  ↑ 99.9 KB/s" } else { s }
}

/// The width the widgets take on the bar (0 without any, or on a side bar).
pub(crate) fn width() -> i32 {
    let t = texts();
    if t.is_empty() || vert() {
        return 0;
    }
    unsafe {
        let [_, f_small, _, _] = bar_fonts();
        let dc = CreateCompatibleDC(null_mut());
        let w: i32 = t.iter().map(|s| text_size(dc, f_small, measure_text(s)).0 + 2 * sc(PAD) + sc(GAP)).sum();
        DeleteDC(dc);
        w + sc(GAP)
    }
}

pub(crate) unsafe fn paint(dc: HDC, x0: i32, top: i32, bot: i32) {
    let t = texts();
    if t.is_empty() || vert() {
        return;
    }
    let [_, f_small, _, _] = bar_fonts();
    let mut x = x0 + sc(GAP);
    let (pt, pb) = (top + sc(4), bot - sc(4));
    for s in &t {
        let w = text_size(dc, f_small, measure_text(s)).0 + 2 * sc(PAD);
        fill(dc, RECT { left: x, top: pt, right: x + w, bottom: pb }, mix(pal().bg, pal().hover, 0.8), sc(8));
        SelectObject(dc, f_small);
        text(dc, s, RECT { left: x, top: pt, right: x + w, bottom: pb }, pal().text, DT_CENTER);
        x += w + sc(GAP);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn processor_load_is_the_share_not_idle() {
        assert_eq!(super::busy((100, 200), (150, 400)), 75);
        assert_eq!(super::busy((0, 0), (0, 0)), 0);
    }

    #[test]
    fn caps() {
        let many = (0..9).map(|i| format!("w{i}")).collect::<Vec<_>>().join("\n");
        assert_eq!(super::parse(&many).len(), 6);
        assert_eq!(super::parse(&"x".repeat(80))[0].chars().count(), 40);
        assert_eq!(super::parse("\n  \nCPU 5%\n"), vec!["CPU 5%"]);
    }

    #[test]
    fn network_rates_handle_the_first_sample_resets_and_elapsed_time() {
        assert_eq!(super::rates(None, (100, 200), 1.0), (0.0, 0.0));
        assert_eq!(super::rates(Some((1_000, 2_000)), (3_000, 2_500), 2.0), (1_000.0, 250.0));
        assert_eq!(super::rates(Some((5_000, 2_000)), (1_000, 3_000), 1.0), (0.0, 1_000.0)); // receive counter reset
        assert_eq!(super::rates(Some((0, 0)), (1, 1), 0.0), (0.0, 0.0)); // no elapsed time
    }

    #[test]
    fn network_speed_uses_compact_readable_units() {
        assert_eq!(super::format_rate(0.0), "0 B/s");
        assert_eq!(super::format_rate(999.4), "999 B/s");
        assert_eq!(super::format_rate(999.5), "1.00 KB/s");
        assert_eq!(super::format_rate(12_340.0), "12.3 KB/s");
        assert_eq!(super::format_rate(123_400.0), "123 KB/s");
        assert_eq!(super::format_rate(1_234_000_000.0), "1.23 GB/s");
        assert_eq!(super::format_rate(f64::NAN), "0 B/s");
    }

    #[test]
    fn network_pills_are_measured_at_their_widest_value() {
        let text = format!("↓ {}  ↑ {}", super::format_rate(12_340.0), super::format_rate(28_110.0));
        assert_eq!(super::measure_text(&text), "↓ 99.9 KB/s  ↑ 99.9 KB/s");
        assert_eq!(super::measure_text("CPU 9%"), "CPU 9%");
    }

    #[test]
    fn network_counters_can_be_read() {
        assert!(super::network_counters().is_some(), "GetIfTable2 should return the interface table");
    }
}
