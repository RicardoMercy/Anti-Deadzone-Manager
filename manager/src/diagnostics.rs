//! Zero-overhead diagnostics logger for Anti-Deadzone Manager.
//!
//! Guarantees 0% impact on 1% / 0.1% game lows:
//!   - Zero background threads, zero ongoing timers, zero changes to game DLLs.
//!   - Discrete lifecycle events are kept in a tiny fixed in-memory ring buffer (~32 KB RAM).
//!   - Disk writes (`data\manager.log`) happen ONLY on fatal panic, app exit, or when the user
//!     clicks "Copy log" / "Open log folder" in Settings.
//!   - Single rolling file capped at 256 KB (rotates once to `manager.log.old`, max 2 files total).
//!   - Auto-redacts `%USERPROFILE%` paths before storing or copying to clipboard.

use crate::core::{current_unix_secs, data_dir, to_wide, APP_VERSION};
use std::collections::{HashMap, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::HWND;

const MAX_RING_LINES: usize = 256;
const MAX_FILE_BYTES: u64 = 256 * 1024;
const COPY_TAIL_LINES: usize = 200;
const COPY_TAIL_BYTES: u64 = 128 * 1024;
const BURST_WINDOW: Duration = Duration::from_millis(1000);
const BURST_CAP: usize = 32;
const CF_UNICODETEXT: u32 = 13;
const GMEM_MOVEABLE: u32 = 0x0002;

#[repr(C)]
struct ProcessMemoryCountersEx {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_usage: usize,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> isize;
    fn K32GetProcessMemoryInfo(
        process: isize,
        ppsmem_counters: *mut ProcessMemoryCountersEx,
        cb: u32,
    ) -> i32;
    fn GlobalAlloc(u_flags: u32, dw_bytes: usize) -> isize;
    fn GlobalLock(h_mem: isize) -> *mut u16;
    fn GlobalUnlock(h_mem: isize) -> i32;
    fn GlobalFree(h_mem: isize) -> isize;
}

#[link(name = "user32")]
extern "system" {
    fn OpenClipboard(h_wnd_new_owner: HWND) -> i32;
    fn CloseClipboard() -> i32;
    fn EmptyClipboard() -> i32;
    fn SetClipboardData(u_format: u32, h_mem: isize) -> isize;
}

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        hwnd: HWND,
        lp_operation: *const u16,
        lp_file: *const u16,
        lp_parameters: *const u16,
        lp_directory: *const u16,
        n_show_cmd: i32,
    ) -> isize;
}

struct LogRing {
    unflushed: VecDeque<String>,
    recent_burst: HashMap<u64, Instant>,
}

impl LogRing {
    fn new() -> Self {
        Self {
            unflushed: VecDeque::with_capacity(64),
            recent_burst: HashMap::new(),
        }
    }

    fn push_line(&mut self, tag: &str, detail: &str, now_secs: u64, now_inst: Instant) -> bool {
        let key = fnv1a_pair(tag, detail);
        if let Some(&prev) = self.recent_burst.get(&key) {
            if now_inst.saturating_duration_since(prev) < BURST_WINDOW {
                return false;
            }
        }
        if self.recent_burst.len() >= BURST_CAP {
            self.recent_burst
                .retain(|_, at| now_inst.saturating_duration_since(*at) < BURST_WINDOW);
            if self.recent_burst.len() >= BURST_CAP {
                self.recent_burst.clear();
            }
        }
        self.recent_burst.insert(key, now_inst);

        let safe = redact_user_profile(detail)
            .replace(['\r', '\n'], " ");
        let trimmed: String = if safe.chars().count() > 260 {
            safe.chars().take(257).collect::<String>() + "..."
        } else {
            safe
        };
        let line = if trimmed.is_empty() {
            format!("[{}] [{}]", format_utc(now_secs), tag)
        } else {
            format!("[{}] [{}] {}", format_utc(now_secs), tag, trimmed)
        };
        if self.unflushed.len() >= MAX_RING_LINES {
            self.unflushed.pop_front();
        }
        self.unflushed.push_back(line);
        true
    }
}

static LOG_STATE: Mutex<Option<LogRing>> = Mutex::new(None);

fn fnv1a_pair(a: &str, b: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in a.bytes().chain(std::iter::once(0)).chain(b.bytes()) {
        h ^= byte as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Howard Hinnant's civil-from-days UTC formatter (`YYYY-MM-DDTHH:MM:SSZ`), zero dependencies.
pub(crate) fn format_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let tod = secs % 86_400;
    let hh = tod / 3600;
    let mm = (tod % 3600) / 60;
    let ss = tod % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let y = y + i64::from(m <= 2);

    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
}

fn cached_user_profile() -> Option<&'static str> {
    static PROFILE: OnceLock<Option<String>> = OnceLock::new();
    PROFILE
        .get_or_init(|| {
            std::env::var("USERPROFILE")
                .ok()
                .map(|s| s.trim_end_matches(['\\', '/']).to_string())
                .filter(|s| s.len() >= 4)
        })
        .as_deref()
}

fn replace_ascii_ci(input: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() || input.len() < needle.len() {
        return input.to_string();
    }
    let inp_bytes = input.as_bytes();
    let ned_bytes = needle.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < inp_bytes.len() {
        if i + ned_bytes.len() <= inp_bytes.len()
            && inp_bytes[i..i + ned_bytes.len()].eq_ignore_ascii_case(ned_bytes)
        {
            out.push_str(replacement);
            i += ned_bytes.len();
        } else {
            let Some(ch) = input[i..].chars().next() else {
                break;
            };
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

pub(crate) fn redact_with(s: &str, profile: &str) -> String {
    let trimmed = profile.trim_end_matches(['\\', '/']);
    if trimmed.len() < 4 {
        return s.to_string();
    }
    let slash = trimmed.replace('\\', "/");
    let step1 = replace_ascii_ci(s, trimmed, "%USERPROFILE%");
    if slash != trimmed {
        replace_ascii_ci(&step1, &slash, "%USERPROFILE%")
    } else {
        step1
    }
}

pub fn redact_user_profile(s: &str) -> String {
    match cached_user_profile() {
        Some(p) => redact_with(s, p),
        None => s.to_string(),
    }
}

fn process_memory_summary() -> String {
    unsafe {
        let mut m: ProcessMemoryCountersEx = std::mem::zeroed();
        m.cb = std::mem::size_of::<ProcessMemoryCountersEx>() as u32;
        if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut m, m.cb) == 0 {
            return "Memory unavailable".to_string();
        }
        let mib = |b: usize| b as f64 / 1_048_576.0;
        format!(
            "Working set {:.1} MiB (peak {:.1} MiB), Private {:.1} MiB",
            mib(m.working_set_size),
            mib(m.peak_working_set_size),
            mib(m.private_usage)
        )
    }
}

/// Appends one discrete lifecycle event to the in-memory ring buffer (zero disk I/O).
pub fn record(tag: &str, detail: &str) {
    let now_secs = current_unix_secs();
    let now_inst = Instant::now();
    let mut guard = LOG_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let state = guard.get_or_insert_with(LogRing::new);
    state.push_line(tag, detail, now_secs, now_inst);
}

fn write_lines_rolling(dir: &Path, lines: &[String]) {
    if lines.is_empty() {
        return;
    }
    let _ = fs::create_dir_all(dir);
    let log_file = dir.join("manager.log");
    let old_file = dir.join("manager.log.old");
    if log_file.metadata().is_ok_and(|m| m.len() >= MAX_FILE_BYTES) {
        let _ = fs::remove_file(&old_file);
        let _ = fs::rename(&log_file, &old_file);
    }
    let Ok(mut f) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_file)
    else {
        return;
    };
    let mut buf = String::with_capacity(lines.len() * 64);
    for line in lines {
        buf.push_str(line);
        buf.push('\n');
    }
    let _ = f.write_all(buf.as_bytes());
}

pub(crate) fn flush_to_dir(dir: &Path) {
    let pending: Vec<String> = {
        let mut guard = LOG_STATE.lock().unwrap_or_else(|e| e.into_inner());
        let Some(state) = guard.as_mut() else {
            return;
        };
        state.unflushed.drain(..).collect()
    };
    write_lines_rolling(dir, &pending);
}

/// Flushes buffered events to `data\manager.log` (called on panic, shutdown, or explicit user action).
pub fn flush_to_disk() {
    flush_to_dir(&data_dir());
}

pub fn record_panic(info: &std::panic::PanicHookInfo<'_>) {
    let location = info
        .location()
        .map(|l| {
            let file = Path::new(l.file())
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            format!("{file}:{}", l.line())
        })
        .unwrap_or_else(|| "unknown".to_string());
    let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
        *s
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.as_str()
    } else {
        "panic"
    };
    record("panic", &format!("{location} {payload}"));
    flush_to_disk();
}

fn read_tail(path: &Path, limit: u64) -> String {
    let Ok(mut f) = fs::File::open(path) else {
        return String::new();
    };
    let len = f.metadata().map_or(0, |m| m.len());
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(limit)));
    let mut data = Vec::new();
    let _ = f.take(limit).read_to_end(&mut data);
    String::from_utf8_lossy(&data).into_owned()
}

pub(crate) fn build_report_from_dir(dir: &Path, summary: &str) -> String {
    flush_to_dir(dir);
    let mut raw = read_tail(&dir.join("manager.log"), COPY_TAIL_BYTES);
    if raw.len() < COPY_TAIL_BYTES as usize && raw.lines().take(COPY_TAIL_LINES).count() < COPY_TAIL_LINES {
        let prev = read_tail(
            &dir.join("manager.log.old"),
            COPY_TAIL_BYTES - raw.len() as u64,
        );
        if !prev.is_empty() {
            raw = prev + &raw;
        }
    }
    let mut lines: Vec<&str> = raw.lines().rev().take(COPY_TAIL_LINES).collect();
    lines.reverse();

    let mut out = format!(
        "Anti-Deadzone Manager v{APP_VERSION} diagnostics\r\n\
         Copied (UTC): {}\r\n\
         Arch: {}\r\n\
         {}\r\n\
         State: {}\r\n\
         \r\n\
         Recent events ({}):\r\n",
        format_utc(current_unix_secs()),
        std::env::consts::ARCH,
        process_memory_summary(),
        redact_user_profile(summary),
        lines.len(),
    );
    out.push_str(&lines.join("\r\n"));
    out.push_str("\r\n");
    out
}

pub fn copy_report(summary: &str) -> String {
    build_report_from_dir(&data_dir(), summary)
}

pub fn copy_to_clipboard(hwnd: HWND, text: &str) -> bool {
    let wide = to_wide(text);
    let byte_len = wide.len() * 2;
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return false;
        }
        EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
        if hmem == 0 {
            CloseClipboard();
            return false;
        }
        let dst = GlobalLock(hmem);
        if dst.is_null() {
            GlobalFree(hmem);
            CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        GlobalUnlock(hmem);
        if SetClipboardData(CF_UNICODETEXT, hmem) == 0 {
            GlobalFree(hmem);
            CloseClipboard();
            return false;
        }
        CloseClipboard();
        true
    }
}

pub fn open_log_folder() {
    flush_to_disk();
    let dir = data_dir();
    let file = dir.join("manager.log");
    unsafe {
        let verb = to_wide("open");
        if file.is_file() {
            let exe = to_wide("explorer.exe");
            let args = to_wide(&format!("/select,\"{}\"", file.display()));
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                exe.as_ptr(),
                args.as_ptr(),
                std::ptr::null(),
                1, /* SW_SHOWNORMAL */
            );
        } else {
            let _ = fs::create_dir_all(&dir);
            let target = to_wide(&dir.to_string_lossy());
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1, /* SW_SHOWNORMAL */
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_formatting_epoch_and_known_date() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        // 2026-12-29T02:30:00Z
        assert_eq!(format_utc(1_798_511_400), "2026-12-29T02:30:00Z");
    }

    #[test]
    fn redacts_user_profile_case_insensitively() {
        let prof = r"C:\Users\Alice";
        assert_eq!(
            redact_with(r"err in c:\users\alice\Games\foo.exe", prof),
            r"err in %USERPROFILE%\Games\foo.exe"
        );
        assert_eq!(
            redact_with("err in C:/Users/Alice/AppData/Local/RHI", prof),
            "err in %USERPROFILE%/AppData/Local/RHI"
        );
    }

    #[test]
    fn ring_buffer_burst_rotation_and_report() {
        let dir = std::env::temp_dir().join(format!("adz-diag-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mut lr = LogRing::new();
        let t0 = Instant::now();
        assert!(lr.push_line("sync", "dup-msg", 1_798_511_400, t0));
        assert!(!lr.push_line("sync", "dup-msg", 1_798_511_400, t0 + Duration::from_millis(200)));
        assert!(lr.push_line("sync", "dup-msg", 1_798_511_401, t0 + Duration::from_millis(1100)));
        assert_eq!(lr.unflushed.len(), 2);

        // Trigger rolling rotation by pre-filling manager.log past MAX_FILE_BYTES.
        fs::write(dir.join("manager.log"), vec![b'x'; MAX_FILE_BYTES as usize + 10]).unwrap();
        let lines: Vec<String> = lr.unflushed.drain(..).collect();
        write_lines_rolling(&dir, &lines);
        assert!(dir.join("manager.log.old").is_file());
        assert!(dir.join("manager.log").is_file());

        let rep = build_report_from_dir(&dir, "admin=true games=5");
        assert!(rep.contains("Anti-Deadzone Manager v"));
        assert!(rep.contains("State: admin=true games=5"));
        assert!(rep.contains("[sync] dup-msg"));

        let _ = fs::remove_dir_all(&dir);
    }
}
