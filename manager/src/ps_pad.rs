//! Zero-overhead native PlayStation (DualSense, DualSense Edge, DualShock 4) HID input reader.
//!
//! - Zero extra crates, zero `setupapi.dll` import, zero static `hid.dll` import.
//! - Uses `user32!GetRawInputDeviceList` / `GetRawInputDeviceInfoW` to enumerate Sony HID gamepads
//!   and lazily loads `hid.dll` from System32 (`LOAD_LIBRARY_SEARCH_SYSTEM32`) solely to query
//!   `InputReportByteLength` via `HidD_GetPreparsedData` / `HidP_GetCaps`.
//! - Opens devices read-only with `FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_FLAG_OVERLAPPED` so
//!   games are never locked out.
//! - Spawns ONE 64 KB stack reader thread only while a Sony pad is connected AND polling is active;
//!   tears it down immediately when inactive or disconnected (0 threads, 0 handles, 0% CPU idle).

use crate::bindings::{pad_mask, PadStyle};
use crate::controller::{XInputGamepad, XInputStateEx};
use crate::core::to_wide;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Instant;

const SONY_VID: u16 = 0x054C;
const RIM_TYPEHID: u32 = 2;
const RIDI_DEVICEINFO: u32 = 0x2000_000B;
const RIDI_DEVICENAME: u32 = 0x2000_0007;
const GENERIC_READ: u32 = 0x8000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const ERROR_IO_PENDING: u32 = 997;
const WAIT_OBJECT_0: u32 = 0;
const INFINITE: u32 = 0xFFFF_FFFF;
const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
const INVALID_HANDLE: *mut c_void = -1isize as *mut c_void;

// Lock-free snapshot read by modal dialogs without opening a second HID handle.
static PS_MODAL_BUTTONS: AtomicU32 = AtomicU32::new(0);
static PS_CONNECTED_GLOBAL: AtomicBool = AtomicBool::new(false);

/// Returns `(buttons_mask, connected)` for the active native PlayStation pad, if any.
pub fn latest_modal_buttons() -> (u16, bool) {
    if !PS_CONNECTED_GLOBAL.load(Ordering::Acquire) {
        return (0, false);
    }
    (PS_MODAL_BUTTONS.load(Ordering::Relaxed) as u16, true)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PsModel {
    DualShock4,
    DualSense,
}

impl PsModel {
    pub fn to_pad_style(self) -> PadStyle {
        match self {
            PsModel::DualShock4 => PadStyle::PlayStation4,
            PsModel::DualSense => PadStyle::PlayStation5,
        }
    }
}

pub fn identify_sony_pid(vid: u16, pid: u16) -> Option<PsModel> {
    if vid != SONY_VID {
        return None;
    }
    match pid {
        0x05C4 | 0x09CC | 0x0BA0 => Some(PsModel::DualShock4),
        0x0CE6 | 0x0DF2 => Some(PsModel::DualSense),
        _ => None,
    }
}

#[inline]
fn axis_x(v: u8) -> i16 {
    let d = v as i32 - 128;
    // Snap ±3 raw-byte center jitter (~2.3%) to 0 so idle Sony pads generate 0 mutex locks/sec.
    if d.abs() <= 3 {
        return 0;
    }
    (d * 257).clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

#[inline]
fn axis_y(v: u8) -> i16 {
    let d = 128 - v as i32;
    if d.abs() <= 3 {
        return 0;
    }
    (d * 257).clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

fn build_gamepad(
    lx: u8,
    ly: u8,
    rx: u8,
    ry: u8,
    hat_face: u8,
    misc: u8,
    special: u8,
    l2: u8,
    r2: u8,
) -> XInputGamepad {
    let mut b: u16 = 0;
    match hat_face & 0x0F {
        0 => b |= pad_mask::DPAD_UP as u16,
        1 => b |= (pad_mask::DPAD_UP | pad_mask::DPAD_RIGHT) as u16,
        2 => b |= pad_mask::DPAD_RIGHT as u16,
        3 => b |= (pad_mask::DPAD_DOWN | pad_mask::DPAD_RIGHT) as u16,
        4 => b |= pad_mask::DPAD_DOWN as u16,
        5 => b |= (pad_mask::DPAD_DOWN | pad_mask::DPAD_LEFT) as u16,
        6 => b |= pad_mask::DPAD_LEFT as u16,
        7 => b |= (pad_mask::DPAD_UP | pad_mask::DPAD_LEFT) as u16,
        _ => {}
    }
    // Face buttons mapped to Xbox positions: Square=X, Cross=A, Circle=B, Triangle=Y.
    if (hat_face & 0x10) != 0 {
        b |= pad_mask::BTN_X as u16;
    }
    if (hat_face & 0x20) != 0 {
        b |= pad_mask::BTN_A as u16;
    }
    if (hat_face & 0x40) != 0 {
        b |= pad_mask::BTN_B as u16;
    }
    if (hat_face & 0x80) != 0 {
        b |= pad_mask::BTN_Y as u16;
    }
    // L1 / R1 / Share(Create) / Options / L3 / R3
    if (misc & 0x01) != 0 {
        b |= pad_mask::LEFT_SHOULDER as u16;
    }
    if (misc & 0x02) != 0 {
        b |= pad_mask::RIGHT_SHOULDER as u16;
    }
    if (misc & 0x10) != 0 {
        b |= pad_mask::BACK as u16;
    }
    if (misc & 0x20) != 0 {
        b |= pad_mask::START as u16;
    }
    if (misc & 0x40) != 0 {
        b |= pad_mask::LEFT_THUMB as u16;
    }
    if (misc & 0x80) != 0 {
        b |= pad_mask::RIGHT_THUMB as u16;
    }
    // PS / Touchpad
    if (special & 0x01) != 0 {
        b |= pad_mask::GUIDE as u16;
    }
    if (special & 0x02) != 0 {
        b |= pad_mask::SHARE as u16;
    }
    let mut left_trigger = l2;
    let mut right_trigger = r2;
    // Digital L2/R2 fallback for minimal reports where analog byte stays 0.
    if (misc & 0x04) != 0 && left_trigger == 0 {
        left_trigger = 255;
    }
    if (misc & 0x08) != 0 && right_trigger == 0 {
        right_trigger = 255;
    }
    XInputGamepad {
        buttons: b,
        left_trigger,
        right_trigger,
        thumb_lx: axis_x(lx),
        thumb_ly: axis_y(ly),
        thumb_rx: axis_x(rx),
        thumb_ry: axis_y(ry),
    }
}

/// Parses a raw PlayStation HID input report into an `XInputGamepad` snapshot.
/// Layouts match SDL (`SDL_hidapi_ps4.c` / `SDL_hidapi_ps5.c`) and RHI `PlayStationPad.cs`.
pub fn parse_ps_report(model: PsModel, usb: bool, report: &[u8]) -> Option<XInputGamepad> {
    if report.len() < 10 {
        return None;
    }
    let id = report[0];
    let ds4_layout = |d: &[u8]| -> Option<XInputGamepad> {
        if d.len() < 9 {
            return None;
        }
        Some(build_gamepad(
            d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7], d[8],
        ))
    };
    let ds5_layout = |d: &[u8]| -> Option<XInputGamepad> {
        if d.len() < 10 {
            return None;
        }
        Some(build_gamepad(
            d[0], d[1], d[2], d[3], d[7], d[8], d[9], d[4], d[5],
        ))
    };
    match model {
        PsModel::DualShock4 => match id {
            0x01 => ds4_layout(&report[1..]),
            0x11 if report.len() >= 12 => ds4_layout(&report[3..]),
            _ => None,
        },
        PsModel::DualSense => match id {
            0x01 if usb => ds5_layout(&report[1..]),
            0x01 => ds4_layout(&report[1..]), // BT simple report uses DS4 layout
            0x31 if report.len() >= 12 => ds5_layout(&report[2..]),
            _ => None,
        },
    }
}

// --- Win32 Raw Input / File / Dynamic hid.dll FFI ---

#[repr(C)]
struct RawInputDeviceList {
    h_device: *mut c_void,
    dw_type: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RidDeviceInfoHid {
    dw_vendor_id: u32,
    dw_product_id: u32,
    dw_version_number: u32,
    us_usage_page: u16,
    us_usage: u16,
}

#[repr(C)]
struct RidDeviceInfo {
    cb_size: u32,
    dw_type: u32,
    hid: RidDeviceInfoHid,
    _pad: [u32; 2],
}

#[repr(C)]
struct HidpCaps {
    usage: u16,
    usage_page: u16,
    input_report_byte_length: u16,
    output_report_byte_length: u16,
    feature_report_byte_length: u16,
    reserved: [u16; 17],
    number_link_collection_nodes: u16,
    number_input_button_caps: u16,
    number_input_value_caps: u16,
    number_input_data_indices: u16,
    number_output_button_caps: u16,
    number_output_value_caps: u16,
    number_output_data_indices: u16,
    number_feature_button_caps: u16,
    number_feature_value_caps: u16,
    number_feature_data_indices: u16,
}

#[repr(C)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    h_event: *mut c_void,
}

#[link(name = "user32")]
extern "system" {
    fn GetRawInputDeviceList(
        p_raw_input_device_list: *mut RawInputDeviceList,
        pui_num_devices: *mut u32,
        cb_size: u32,
    ) -> u32;
    fn GetRawInputDeviceInfoW(
        h_device: *mut c_void,
        ui_command: u32,
        p_data: *mut c_void,
        pcb_size: *mut u32,
    ) -> u32;
}

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryExW(
        lp_lib_file_name: *const u16,
        h_file: *mut c_void,
        dw_flags: u32,
    ) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *mut c_void;
    fn CreateFileW(
        lp_file_name: *const u16,
        dw_desired_access: u32,
        dw_share_mode: u32,
        lp_security_attributes: *const c_void,
        dw_creation_disposition: u32,
        dw_flags_and_attributes: u32,
        h_template_file: *mut c_void,
    ) -> *mut c_void;
    fn ReadFile(
        h_file: *mut c_void,
        lp_buffer: *mut u8,
        n_number_of_bytes_to_read: u32,
        lp_number_of_bytes_read: *mut u32,
        lp_overlapped: *mut Overlapped,
    ) -> i32;
    fn GetOverlappedResult(
        h_file: *mut c_void,
        lp_overlapped: *mut Overlapped,
        lp_number_of_bytes_transferred: *mut u32,
        b_wait: i32,
    ) -> i32;
    fn CancelIoEx(h_file: *mut c_void, lp_overlapped: *const Overlapped) -> i32;
    fn CreateEventW(
        lp_event_attributes: *const c_void,
        b_manual_reset: i32,
        b_initial_state: i32,
        lp_name: *const u16,
    ) -> *mut c_void;
    fn SetEvent(h_event: *mut c_void) -> i32;
    fn ResetEvent(h_event: *mut c_void) -> i32;
    fn WaitForMultipleObjects(
        n_count: u32,
        lp_handles: *const *mut c_void,
        b_wait_all: i32,
        dw_milliseconds: u32,
    ) -> u32;
    fn GetLastError() -> u32;
    fn CloseHandle(h_object: *mut c_void) -> i32;
}

type FnGetPreparsed = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> u8;
type FnFreePreparsed = unsafe extern "system" fn(*mut c_void) -> u8;
type FnGetCaps = unsafe extern "system" fn(*mut c_void, *mut HidpCaps) -> i32;

struct HidApi {
    get_preparsed: FnGetPreparsed,
    free_preparsed: FnFreePreparsed,
    get_caps: FnGetCaps,
}

fn hid_api() -> Option<&'static HidApi> {
    static API: OnceLock<Option<HidApi>> = OnceLock::new();
    API.get_or_init(|| unsafe {
        let name = to_wide("hid.dll");
        let h = LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if h.is_null() {
            return None;
        }
        let p_get = GetProcAddress(h, c"HidD_GetPreparsedData".as_ptr() as *const u8);
        let p_free = GetProcAddress(h, c"HidD_FreePreparsedData".as_ptr() as *const u8);
        let p_caps = GetProcAddress(h, c"HidP_GetCaps".as_ptr() as *const u8);
        if p_get.is_null() || p_free.is_null() || p_caps.is_null() {
            return None;
        }
        Some(HidApi {
            get_preparsed: std::mem::transmute::<*mut c_void, FnGetPreparsed>(p_get),
            free_preparsed: std::mem::transmute::<*mut c_void, FnFreePreparsed>(p_free),
            get_caps: std::mem::transmute::<*mut c_void, FnGetCaps>(p_caps),
        })
    })
    .as_ref()
}

fn query_input_report_len(handle: *mut c_void) -> Option<usize> {
    let api = hid_api()?;
    unsafe {
        let mut ppd: *mut c_void = std::ptr::null_mut();
        if (api.get_preparsed)(handle, &mut ppd) == 0 || ppd.is_null() {
            return None;
        }
        let mut caps: HidpCaps = std::mem::zeroed();
        let st = (api.get_caps)(ppd, &mut caps);
        (api.free_preparsed)(ppd);
        if st >= 0 && caps.input_report_byte_length >= 10 && caps.input_report_byte_length <= 4096 {
            Some(caps.input_report_byte_length as usize)
        } else {
            None
        }
    }
}

fn find_sony_hid_devices() -> Vec<(Vec<u16>, PsModel)> {
    let mut found = Vec::new();
    unsafe {
        let mut count: u32 = 0;
        let elem_sz = std::mem::size_of::<RawInputDeviceList>() as u32;
        if GetRawInputDeviceList(std::ptr::null_mut(), &mut count, elem_sz) != 0 || count == 0 {
            return found;
        }
        let mut cap = (count as usize + 8).min(512);
        let mut list: Vec<RawInputDeviceList> = Vec::with_capacity(cap);
        let mut got = u32::MAX;
        for _ in 0..2 {
            list.reserve(cap.saturating_sub(list.capacity()));
            let mut actual = cap as u32;
            let r = GetRawInputDeviceList(list.as_mut_ptr(), &mut actual, elem_sz);
            if r != u32::MAX {
                got = r;
                break;
            }
            if actual == 0 || actual as usize <= cap {
                break;
            }
            cap = (actual as usize + 8).min(512);
        }
        if got == u32::MAX {
            return found;
        }
        list.set_len(got as usize);

        for dev in &list {
            if dev.dw_type != RIM_TYPEHID || dev.h_device.is_null() {
                continue;
            }
            let mut info: RidDeviceInfo = std::mem::zeroed();
            info.cb_size = std::mem::size_of::<RidDeviceInfo>() as u32;
            let mut info_sz = info.cb_size;
            let r = GetRawInputDeviceInfoW(
                dev.h_device,
                RIDI_DEVICEINFO,
                &mut info as *mut RidDeviceInfo as *mut c_void,
                &mut info_sz,
            );
            if r == u32::MAX || info.dw_type != RIM_TYPEHID {
                continue;
            }
            // Generic Desktop (0x01): Gamepad (0x05) or Joystick (0x04).
            if info.hid.us_usage_page != 0x01
                || (info.hid.us_usage != 0x05 && info.hid.us_usage != 0x04)
            {
                continue;
            }
            let Some(model) =
                identify_sony_pid(info.hid.dw_vendor_id as u16, info.hid.dw_product_id as u16)
            else {
                continue;
            };
            let mut name_chars: u32 = 0;
            GetRawInputDeviceInfoW(
                dev.h_device,
                RIDI_DEVICENAME,
                std::ptr::null_mut(),
                &mut name_chars,
            );
            if name_chars == 0 || name_chars > 1024 {
                continue;
            }
            let mut name_buf = vec![0u16; name_chars as usize + 1];
            let mut buf_chars = name_chars;
            let nr = GetRawInputDeviceInfoW(
                dev.h_device,
                RIDI_DEVICENAME,
                name_buf.as_mut_ptr() as *mut c_void,
                &mut buf_chars,
            );
            if nr == u32::MAX || nr == 0 {
                continue;
            }
            if let Some(last) = name_buf.last_mut() {
                *last = 0;
            }
            found.push((name_buf, model));
        }
    }
    found
}

#[derive(Default)]
struct SharedState {
    packet_number: u32,
    gamepad: XInputGamepad,
    has_report: bool,
}

fn eq_gamepad(a: &XInputGamepad, b: &XInputGamepad) -> bool {
    a.buttons == b.buttons
        && a.left_trigger == b.left_trigger
        && a.right_trigger == b.right_trigger
        && a.thumb_lx == b.thumb_lx
        && a.thumb_ly == b.thumb_ly
        && a.thumb_rx == b.thumb_rx
        && a.thumb_ry == b.thumb_ry
}

struct SendHandle(isize);
unsafe impl Send for SendHandle {}

struct ReaderSession {
    model: PsModel,
    stop: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    stop_event: isize,
    shared: Arc<Mutex<SharedState>>,
    thread: Option<JoinHandle<()>>,
}

pub struct PsPadReader {
    active: bool,
    session: Option<ReaderSession>,
    last_probe: Instant,
}

impl Default for PsPadReader {
    fn default() -> Self {
        Self::new()
    }
}

impl PsPadReader {
    pub fn new() -> Self {
        Self {
            active: false,
            session: None,
            last_probe: Instant::now() - std::time::Duration::from_secs(2),
        }
    }

    pub fn set_active(&mut self, active: bool) {
        if active == self.active {
            return;
        }
        self.active = active;
        if !active {
            self.disconnect();
        } else {
            self.last_probe = Instant::now() - std::time::Duration::from_secs(2);
        }
    }

    fn disconnect(&mut self) {
        let Some(mut sess) = self.session.take() else {
            return;
        };
        sess.stop.store(true, Ordering::Release);
        PS_CONNECTED_GLOBAL.store(false, Ordering::Release);
        PS_MODAL_BUTTONS.store(0, Ordering::Release);
        if sess.stop_event != 0 {
            unsafe {
                SetEvent(sess.stop_event as *mut c_void);
            }
        }
        if let Some(t) = sess.thread.take() {
            let _ = t.join();
        }
        if sess.stop_event != 0 {
            unsafe {
                CloseHandle(sess.stop_event as *mut c_void);
            }
        }
    }

    fn try_connect(&mut self) {
        let mut chosen = None;
        for (path, model) in find_sony_hid_devices() {
            let handle = unsafe {
                CreateFileW(
                    path.as_ptr(),
                    GENERIC_READ,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED,
                    std::ptr::null_mut(),
                )
            };
            if handle.is_null() || handle == INVALID_HANDLE {
                continue;
            }
            let Some(report_len) = query_input_report_len(handle) else {
                unsafe {
                    CloseHandle(handle);
                }
                continue;
            };
            chosen = Some((handle, model, report_len));
            break;
        }
        let Some((handle, model, report_len)) = chosen else {
            return;
        };
        let stop_event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if stop_event.is_null() {
            unsafe {
                CloseHandle(handle);
            }
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let alive = Arc::new(AtomicBool::new(true));
        let shared = Arc::new(Mutex::new(SharedState::default()));

        let stop_t = Arc::clone(&stop);
        let alive_t = Arc::clone(&alive);
        let shared_t = Arc::clone(&shared);
        let h_send = SendHandle(handle as isize);
        let ev_send = SendHandle(stop_event as isize);
        let usb = report_len == 64;

        let spawned = std::thread::Builder::new()
            .name("adz-ps-pad".to_string())
            .stack_size(64 * 1024)
            .spawn(move || {
                let h = h_send.0 as *mut c_void;
                let stop_ev = ev_send.0 as *mut c_void;
                let ov_ev = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
                if ov_ev.is_null() {
                    unsafe {
                        CloseHandle(h);
                    }
                    alive_t.store(false, Ordering::Release);
                    return;
                }
                let mut buf = vec![0u8; report_len.min(4096)];
                let mut prev = XInputGamepad::default();
                let mut has_prev = false;
                let handles = [ov_ev, stop_ev];

                while !stop_t.load(Ordering::Acquire) {
                    unsafe {
                        ResetEvent(ov_ev);
                        let mut ov: Overlapped = std::mem::zeroed();
                        ov.h_event = ov_ev;
                        let mut got: u32 = 0;
                        let ok = ReadFile(h, buf.as_mut_ptr(), buf.len() as u32, &mut got, &mut ov);
                        let bytes_read = if ok != 0 {
                            if got > 0 {
                                got as usize
                            } else {
                                ov.internal_high
                            }
                        } else if GetLastError() == ERROR_IO_PENDING {
                            let wait = WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE);
                            if wait != WAIT_OBJECT_0 || stop_t.load(Ordering::Acquire) {
                                CancelIoEx(h, &ov);
                                // Wait for cancelled IRP to finish before dropping stack ov / heap buf.
                                let mut xfer: u32 = 0;
                                let _ = GetOverlappedResult(h, &mut ov, &mut xfer, 1);
                                break;
                            }
                            let mut xfer: u32 = 0;
                            if GetOverlappedResult(h, &mut ov, &mut xfer, 0) == 0 {
                                break;
                            }
                            xfer as usize
                        } else {
                            break;
                        };
                        if bytes_read < 10 {
                            continue;
                        }
                        if let Some(gp) = parse_ps_report(model, usb, &buf[..bytes_read]) {
                            if !has_prev || !eq_gamepad(&gp, &prev) {
                                prev = gp;
                                has_prev = true;
                                PS_MODAL_BUTTONS.store(gp.buttons as u32, Ordering::Release);
                                PS_CONNECTED_GLOBAL.store(true, Ordering::Release);
                                if let Ok(mut st) = shared_t.lock() {
                                    st.gamepad = gp;
                                    st.packet_number = st.packet_number.wrapping_add(1).max(1);
                                    st.has_report = true;
                                }
                            }
                        }
                    }
                }
                unsafe {
                    CloseHandle(ov_ev);
                    CloseHandle(h);
                }
                alive_t.store(false, Ordering::Release);
            });

        let Ok(thread) = spawned else {
            unsafe {
                CloseHandle(stop_event);
                CloseHandle(handle);
            }
            return;
        };

        self.session = Some(ReaderSession {
            model,
            stop,
            alive,
            stop_event: stop_event as isize,
            shared,
            thread: Some(thread),
        });
    }

    pub fn read_state(&mut self, fast_probe: bool, xinput_connected: bool) -> Option<(XInputStateEx, PsModel)> {
        if !self.active {
            return None;
        }
        if let Some(ref sess) = self.session {
            if !sess.alive.load(Ordering::Acquire) {
                self.disconnect();
            } else {
                let model = sess.model;
                if let Ok(st) = sess.shared.lock() {
                    if st.has_report {
                        return Some((
                            XInputStateEx {
                                packet_number: st.packet_number,
                                gamepad: st.gamepad,
                                padding_reserved: 0,
                            },
                            model,
                        ));
                    }
                }
                return None;
            }
        }
        let interval_ms = if fast_probe {
            500
        } else if xinput_connected {
            3000
        } else {
            1000
        };
        if self.last_probe.elapsed().as_millis() < interval_ms {
            return None;
        }
        self.last_probe = Instant::now();
        self.try_connect();
        None
    }
}

impl Drop for PsPadReader {
    fn drop(&mut self) {
        self.disconnect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffi_struct_sizes_match_windows_sdk() {
        assert_eq!(std::mem::size_of::<RidDeviceInfo>(), 32);
        assert_eq!(std::mem::size_of::<HidpCaps>(), 64);
        assert_eq!(std::mem::size_of::<Overlapped>(), 32);
    }

    #[test]
    fn identifies_all_supported_sony_pids() {
        assert_eq!(identify_sony_pid(0x054C, 0x05C4), Some(PsModel::DualShock4));
        assert_eq!(identify_sony_pid(0x054C, 0x09CC), Some(PsModel::DualShock4));
        assert_eq!(identify_sony_pid(0x054C, 0x0BA0), Some(PsModel::DualShock4));
        assert_eq!(identify_sony_pid(0x054C, 0x0CE6), Some(PsModel::DualSense));
        assert_eq!(identify_sony_pid(0x054C, 0x0DF2), Some(PsModel::DualSense));
        assert_eq!(identify_sony_pid(0x045E, 0x028E), None);
        assert_eq!(identify_sony_pid(0x054C, 0x1234), None);
        assert_eq!(PsModel::DualShock4.to_pad_style(), PadStyle::PlayStation4);
        assert_eq!(PsModel::DualSense.to_pad_style(), PadStyle::PlayStation5);
    }

    #[test]
    fn parses_ds4_usb_and_bt_reports() {
        // DS4 USB 0x01: sticks [1..5], hat+face [5], misc [6], special [7], L2 [8], R2 [9]
        let mut r = [0u8; 64];
        r[0] = 0x01;
        r[1] = 128; // LX center
        r[2] = 0;   // LY up -> +32767
        r[3] = 255; // RX right
        r[4] = 255; // RY down -> negative
        r[5] = 0x20 | 0x02; // Cross + D-Right
        r[6] = 0x01 | 0x10 | 0x20 | 0x40; // L1 + Share + Options + L3
        r[7] = 0x01 | 0x02; // PS + Touchpad
        r[8] = 200;
        r[9] = 180;
        let gp = parse_ps_report(PsModel::DualShock4, true, &r).unwrap();
        assert_eq!(gp.thumb_lx, 0);
        assert_eq!(gp.thumb_ly, i16::MAX);
        assert!(gp.thumb_rx > 32000);
        assert!(gp.thumb_ry < -32000);
        assert_eq!(
            gp.buttons as u32,
            pad_mask::BTN_A
                | pad_mask::DPAD_RIGHT
                | pad_mask::LEFT_SHOULDER
                | pad_mask::BACK
                | pad_mask::START
                | pad_mask::LEFT_THUMB
                | pad_mask::GUIDE
                | pad_mask::SHARE
        );
        assert_eq!(gp.left_trigger, 200);
        assert_eq!(gp.right_trigger, 180);

        // DS4 BT extended 0x11: shifted +2 bytes
        let mut bt = [0u8; 78];
        bt[0] = 0x11;
        bt[3] = 128;
        bt[4] = 128;
        bt[5] = 128;
        bt[6] = 128;
        bt[7] = 0x40 | 0x80 | 0x08; // Circle + Triangle + neutral hat
        bt[8] = 0x02 | 0x80; // R1 + R3
        bt[10] = 0;
        bt[11] = 255;
        let gp_bt = parse_ps_report(PsModel::DualShock4, false, &bt).unwrap();
        assert_eq!(
            gp_bt.buttons as u32,
            pad_mask::BTN_B | pad_mask::BTN_Y | pad_mask::RIGHT_SHOULDER | pad_mask::RIGHT_THUMB
        );
        assert_eq!(gp_bt.left_trigger, 0);
        assert_eq!(gp_bt.right_trigger, 255);
    }

    #[test]
    fn parses_dualsense_usb_bt_simple_and_bt_extended() {
        // DualSense USB 0x01: sticks [1..5], L2 [5], R2 [6], counter [7], hat+face [8], misc [9], special [10]
        let mut usb = [0u8; 64];
        usb[0] = 0x01;
        usb[1] = 0; // LX left
        usb[2] = 128;
        usb[3] = 128;
        usb[4] = 128;
        usb[5] = 0;
        usb[6] = 0;
        usb[8] = 0x10; // Square + D-Up
        usb[9] = 0x04 | 0x08; // digital L2 + R2 fallback
        usb[10] = 0x02; // Touchpad
        let gp = parse_ps_report(PsModel::DualSense, true, &usb).unwrap();
        assert_eq!(gp.thumb_lx, i16::MIN);
        assert_eq!(gp.left_trigger, 255);
        assert_eq!(gp.right_trigger, 255);
        assert_eq!(gp.buttons as u32, pad_mask::BTN_X | pad_mask::DPAD_UP | pad_mask::SHARE);

        // DualSense BT simple 0x01 (uses DS4 layout)
        let mut simple = [0u8; 10];
        simple[0] = 0x01;
        simple[1..5].copy_from_slice(&[128, 128, 128, 128]);
        simple[5] = 0x20 | 0x04; // Cross + D-Down
        simple[6] = 0x01; // L1
        simple[8] = 175;
        let gp_s = parse_ps_report(PsModel::DualSense, false, &simple).unwrap();
        assert_eq!(gp_s.buttons as u32, pad_mask::BTN_A | pad_mask::DPAD_DOWN | pad_mask::LEFT_SHOULDER);
        assert_eq!(gp_s.left_trigger, 175);

        // DualSense BT extended 0x31: shifted +1 byte vs USB
        let mut ext = [0u8; 78];
        ext[0] = 0x31;
        ext[2..6].copy_from_slice(&[128, 128, 128, 128]);
        ext[6] = 220;
        ext[7] = 190;
        ext[9] = 0x80 | 0x06; // Triangle + D-Left
        ext[10] = 0x10 | 0x20; // Create + Options
        ext[11] = 0x01; // PS
        let gp_e = parse_ps_report(PsModel::DualSense, false, &ext).unwrap();
        assert_eq!(gp_e.left_trigger, 220);
        assert_eq!(gp_e.right_trigger, 190);
        assert_eq!(
            gp_e.buttons as u32,
            pad_mask::BTN_Y | pad_mask::DPAD_LEFT | pad_mask::BACK | pad_mask::START | pad_mask::GUIDE
        );
    }

    #[test]
    fn maps_all_eight_hat_directions_and_neutral() {
        let cases: &[(u8, u32)] = &[
            (0, pad_mask::DPAD_UP),
            (1, pad_mask::DPAD_UP | pad_mask::DPAD_RIGHT),
            (2, pad_mask::DPAD_RIGHT),
            (3, pad_mask::DPAD_DOWN | pad_mask::DPAD_RIGHT),
            (4, pad_mask::DPAD_DOWN),
            (5, pad_mask::DPAD_DOWN | pad_mask::DPAD_LEFT),
            (6, pad_mask::DPAD_LEFT),
            (7, pad_mask::DPAD_UP | pad_mask::DPAD_LEFT),
            (8, 0),
            (15, 0),
        ];
        for &(hat, expected) in cases {
            let mut r = [0u8; 10];
            r[0] = 0x01;
            r[1..5].copy_from_slice(&[128, 128, 128, 128]);
            r[5] = hat;
            let gp = parse_ps_report(PsModel::DualShock4, true, &r).unwrap();
            assert_eq!(gp.buttons as u32, expected, "hat={hat}");
        }
        assert!(parse_ps_report(PsModel::DualSense, true, &[0x01; 9]).is_none());
        assert!(parse_ps_report(PsModel::DualSense, false, &[0x31; 11]).is_none());
        assert!(parse_ps_report(PsModel::DualShock4, false, &[0x99; 64]).is_none());
    }

    #[test]
    fn snaps_center_jitter_and_parses_ds4_547b_and_ds5_78b_bt_simple() {
        // ±3 raw-byte center jitter snaps cleanly to 0; ±4 starts responding.
        for v in 125u8..=131u8 {
            assert_eq!(axis_x(v), 0, "axis_x({v})");
            assert_eq!(axis_y(v), 0, "axis_y({v})");
        }
        assert!(axis_x(132) > 0 && axis_x(124) < 0);
        assert!(axis_y(132) < 0 && axis_y(124) > 0);

        // DS4 Bluetooth 547-byte 0x11 report (InputReportByteLength = 547 on Windows)
        let mut bt547 = [0u8; 547];
        bt547[0] = 0x11;
        bt547[3] = 127; // within ±3 jitter -> 0
        bt547[4] = 129; // within ±3 jitter -> 0
        bt547[5] = 255;
        bt547[6] = 128;
        bt547[7] = 0x20 | 0x08; // Cross + neutral hat
        bt547[10] = 210;
        let gp = parse_ps_report(PsModel::DualShock4, false, &bt547).unwrap();
        assert_eq!(gp.thumb_lx, 0);
        assert_eq!(gp.thumb_ly, 0);
        assert!(gp.thumb_rx > 32000);
        assert_eq!(gp.buttons as u32, pad_mask::BTN_A);
        assert_eq!(gp.left_trigger, 210);

        // DualSense BT simple 0x01 delivered inside a 78-byte buffer uses DS4 layout
        let mut simple78 = [0u8; 78];
        simple78[0] = 0x01;
        simple78[1..5].copy_from_slice(&[128, 128, 128, 128]);
        simple78[5] = 0x40 | 0x08; // Circle + neutral hat
        simple78[6] = 0x02; // R1
        simple78[8] = 150;
        simple78[9] = 230;
        let gp_s78 = parse_ps_report(PsModel::DualSense, false, &simple78).unwrap();
        assert_eq!(gp_s78.buttons as u32, pad_mask::BTN_B | pad_mask::RIGHT_SHOULDER);
        assert_eq!(gp_s78.left_trigger, 150);
        assert_eq!(gp_s78.right_trigger, 230);
    }
}
