//! Standalone configurable HDR overlay presenter (WARP single-threaded D3D11 + DXGI FP16 scRGB + DirectComposition).
//!
//! Zero game injection, zero shaders, zero static DLL imports, zero GPU 3D driver threads:
//!   - Uses `D3D_DRIVER_TYPE_WARP` + `D3D11_CREATE_DEVICE_SINGLETHREADED` (~2.4 MB private RAM,
//!     0 extra threads, 0 VRAM), falling back to Hardware D3D11 only if WARP is unavailable.
//!   - GDI+ renders the crisp offscreen 32-bit BGRA DIB; each paint converts BGRA8 -> linear RGBA16F
//!     via a 256-entry 2.2-gamma LUT scaled to the user's chosen brightness (`53..=1003 nits`,
//!     default `203 nits` BT.2408 paper white).
//!   - Alpha is always written as 1.0f16 (`0x3C00`) so GDI+ ClearType alpha quirks never erase text.
//!   - When the overlay is closed (`SW_HIDE`), zero CPU/GPU work runs (0% game FPS/1% low impact).

use crate::core::{to_wide, MAX_HDR_NITS, MIN_HDR_NITS};
use std::ffi::c_void;
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{HWND, LUID, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITOR_DEFAULTTONEAREST,
};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

const ONE_F16: u16 = 0x3C00; // 1.0f16

const D3D_DRIVER_TYPE_HARDWARE: u32 = 1;
const D3D_DRIVER_TYPE_WARP: u32 = 5;
const D3D11_CREATE_DEVICE_SINGLETHREADED: u32 = 1;
const D3D11_SDK_VERSION: u32 = 7;
const D3D_FEATURE_LEVEL_11_1: u32 = 0xB100;
const D3D_FEATURE_LEVEL_11_0: u32 = 0xB000;

const DXGI_FORMAT_R16G16B16A16_FLOAT: u32 = 10;
const DXGI_USAGE_RENDER_TARGET_OUTPUT: u32 = 0x20;
const DXGI_SCALING_STRETCH: u32 = 0;
const DXGI_SWAP_EFFECT_FLIP_DISCARD: u32 = 4;
const DXGI_ALPHA_MODE_PREMULTIPLIED: u32 = 1;
const DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709: u32 = 1; // scRGB linear FP16

const QDC_ONLY_ACTIVE_PATHS: u32 = 2;
const DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME: i32 = 1;
const DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO: i32 = 9;

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

const IID_IDXGIDEVICE: Guid = Guid {
    data1: 0x54ec77fa,
    data2: 0x1377,
    data3: 0x44e6,
    data4: [0x8c, 0x32, 0x88, 0xfd, 0x5f, 0x44, 0xc8, 0x4c],
};
const IID_IDXGIFACTORY2: Guid = Guid {
    data1: 0x50c83a1c,
    data2: 0xe072,
    data3: 0x4c48,
    data4: [0x87, 0xb0, 0x36, 0x30, 0xfa, 0x36, 0xa6, 0xd0],
};
const IID_IDXGISWAPCHAIN3: Guid = Guid {
    data1: 0x94d99bdb,
    data2: 0xf1f8,
    data3: 0x4ab0,
    data4: [0xb2, 0x36, 0x7d, 0xa0, 0x17, 0x0e, 0xda, 0xb1],
};
const IID_ID3D11TEXTURE2D: Guid = Guid {
    data1: 0x6f15aaf2,
    data2: 0xd208,
    data3: 0x4e89,
    data4: [0x9a, 0xb4, 0x48, 0x95, 0x35, 0xd3, 0x4f, 0x9c],
};
const IID_IDCOMPOSITIONDEVICE: Guid = Guid {
    data1: 0xC37EA93A,
    data2: 0xE7AA,
    data3: 0x450D,
    data4: [0xB1, 0x6F, 0x97, 0x46, 0xCB, 0x04, 0x07, 0xF3],
};

#[repr(C)]
struct DxgiSampleDesc {
    count: u32,
    quality: u32,
}

#[repr(C)]
struct DxgiSwapChainDesc1 {
    width: u32,
    height: u32,
    format: u32,
    stereo: i32,
    sample_desc: DxgiSampleDesc,
    buffer_usage: u32,
    buffer_count: u32,
    scaling: u32,
    swap_effect: u32,
    alpha_mode: u32,
    flags: u32,
}

#[repr(C)]
struct MonitorInfoExW {
    cb_size: u32,
    rc_monitor: RECT,
    rc_work: RECT,
    dw_flags: u32,
    sz_device: [u16; 32],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DisplayConfigDeviceInfoHeader {
    typ: i32,
    size: u32,
    adapter_id: LUID,
    id: u32,
}

#[repr(C)]
struct DisplayConfigSourceDeviceName {
    header: DisplayConfigDeviceInfoHeader,
    view_gdi_device_name: [u16; 32],
}

#[repr(C)]
struct DisplayConfigGetAdvancedColorInfo {
    header: DisplayConfigDeviceInfoHeader,
    value: u32,
    color_encoding: u32,
    bits_per_color_channel: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DisplayConfigRational {
    numerator: u32,
    denominator: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DisplayConfigPathSourceInfo {
    adapter_id: LUID,
    id: u32,
    mode_info_idx: u32,
    status_flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DisplayConfigPathTargetInfo {
    adapter_id: LUID,
    id: u32,
    mode_info_idx: u32,
    output_technology: u32,
    rotation: u32,
    scaling: u32,
    refresh_rate: DisplayConfigRational,
    scan_line_ordering: u32,
    target_available: i32,
    status_flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DisplayConfigPathInfo {
    source_info: DisplayConfigPathSourceInfo,
    target_info: DisplayConfigPathTargetInfo,
    flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct DisplayConfigModeInfo {
    info_type: u32,
    id: u32,
    adapter_id: LUID,
    _data: [u8; 48],
}

#[link(name = "user32")]
extern "system" {
    fn GetDisplayConfigBufferSizes(
        flags: u32,
        num_path_array_elements: *mut u32,
        num_mode_info_array_elements: *mut u32,
    ) -> i32;
    fn QueryDisplayConfig(
        flags: u32,
        num_path_array_elements: *mut u32,
        path_array: *mut DisplayConfigPathInfo,
        num_mode_info_array_elements: *mut u32,
        mode_info_array: *mut DisplayConfigModeInfo,
        current_topology_id: *mut u32,
    ) -> i32;
    fn DisplayConfigGetDeviceInfo(request_packet: *mut DisplayConfigDeviceInfoHeader) -> i32;
}

type FnD3D11CreateDevice = unsafe extern "system" fn(
    p_adapter: *mut c_void,
    driver_type: u32,
    software: isize,
    flags: u32,
    p_feature_levels: *const u32,
    feature_levels: u32,
    sdk_version: u32,
    pp_device: *mut *mut c_void,
    p_feature_level: *mut u32,
    pp_immediate_context: *mut *mut c_void,
) -> i32;

type FnDCompositionCreateDevice = unsafe extern "system" fn(
    rendering_device: *mut c_void,
    iid: *const Guid,
    dcomposition_device: *mut *mut c_void,
) -> i32;

struct D3DProcs {
    d3d11_create_device: FnD3D11CreateDevice,
    dcomp_create_device: FnDCompositionCreateDevice,
}

fn load_procs() -> Option<&'static D3DProcs> {
    static PROCS: OnceLock<Option<D3DProcs>> = OnceLock::new();
    PROCS
        .get_or_init(|| unsafe {
            let d3d11_name = to_wide("d3d11.dll");
            let dcomp_name = to_wide("dcomp.dll");
            let h_d3d11 = LoadLibraryW(d3d11_name.as_ptr());
            let h_dcomp = LoadLibraryW(dcomp_name.as_ptr());
            if h_d3d11.is_null() || h_dcomp.is_null() {
                return None;
            }
            let p_d3d11 = GetProcAddress(h_d3d11, b"D3D11CreateDevice\0".as_ptr())?;
            let p_dcomp = GetProcAddress(h_dcomp, b"DCompositionCreateDevice\0".as_ptr())?;
            Some(D3DProcs {
                d3d11_create_device: std::mem::transmute::<_, FnD3D11CreateDevice>(p_d3d11),
                dcomp_create_device: std::mem::transmute::<_, FnDCompositionCreateDevice>(p_dcomp),
            })
        })
        .as_ref()
}

unsafe fn create_d3d_device_lean(procs: &D3DProcs) -> Option<(*mut c_void, *mut c_void)> {
    let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
    // Prefer WARP + SINGLETHREADED: zero GPU 3D driver loaded, zero extra threads (~2.4 MB private RAM).
    for (driver, flags) in [
        (D3D_DRIVER_TYPE_WARP, D3D11_CREATE_DEVICE_SINGLETHREADED),
        (D3D_DRIVER_TYPE_HARDWARE, 0),
    ] {
        let mut device: *mut c_void = std::ptr::null_mut();
        let mut ctx: *mut c_void = std::ptr::null_mut();
        let mut chosen = 0u32;
        let hr = (procs.d3d11_create_device)(
            std::ptr::null_mut(),
            driver,
            0,
            flags,
            levels.as_ptr(),
            levels.len() as u32,
            D3D11_SDK_VERSION,
            &mut device,
            &mut chosen,
            &mut ctx,
        );
        if hr == 0 && !device.is_null() && !ctx.is_null() {
            return Some((device, ctx));
        }
        com_release(ctx);
        com_release(device);
    }
    None
}

#[inline]
unsafe fn vtbl_fn<T: Copy>(obj: *mut c_void, idx: usize) -> T {
    let vtbl = *(obj as *const *const usize);
    let fp = *vtbl.add(idx);
    std::mem::transmute_copy::<usize, T>(&fp)
}

#[inline]
unsafe fn com_release(obj: *mut c_void) {
    if !obj.is_null() {
        let f: unsafe extern "system" fn(*mut c_void) -> u32 = vtbl_fn(obj, 2);
        f(obj);
    }
}

#[inline]
unsafe fn com_qi(obj: *mut c_void, iid: &Guid) -> *mut c_void {
    let f: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32 =
        vtbl_fn(obj, 0);
    let mut out: *mut c_void = std::ptr::null_mut();
    if f(obj, iid, &mut out) == 0 {
        out
    } else {
        std::ptr::null_mut()
    }
}

/// Returns true when the monitor containing screen point `(x, y)` is in active HDR mode
/// (`advancedColorEnabled && !wideColorEnforced`, excluding SDR Auto Color Management).
pub fn is_hdr_active_at(x: i32, y: i32) -> bool {
    unsafe {
        let mon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut mi: MonitorInfoExW = std::mem::zeroed();
        mi.cb_size = std::mem::size_of::<MonitorInfoExW>() as u32;
        let has_dev = GetMonitorInfoW(mon, &mut mi as *mut _ as *mut _) != 0;
        let target_len = mi
            .sz_device
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(mi.sz_device.len());
        let target_name = &mi.sz_device[..target_len];

        let mut path_count = 0u32;
        let mut mode_count = 0u32;
        let mut paths = Vec::new();
        let mut modes = Vec::new();
        let mut queried = false;
        for _ in 0..3 {
            if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut path_count, &mut mode_count)
                != 0
                || path_count == 0
            {
                return false;
            }
            paths.resize(path_count as usize, std::mem::zeroed::<DisplayConfigPathInfo>());
            modes.resize(mode_count as usize, std::mem::zeroed::<DisplayConfigModeInfo>());
            let st = QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut path_count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                std::ptr::null_mut(),
            );
            if st == 0 {
                queried = true;
                break;
            }
            if st != 122 /* ERROR_INSUFFICIENT_BUFFER */ {
                return false;
            }
        }
        if !queried {
            return false;
        }

        let mut any_hdr = false;
        let mut matched_any = false;
        for p in &paths[..path_count as usize] {
            let mut color = DisplayConfigGetAdvancedColorInfo {
                header: DisplayConfigDeviceInfoHeader {
                    typ: DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
                    size: std::mem::size_of::<DisplayConfigGetAdvancedColorInfo>() as u32,
                    adapter_id: p.target_info.adapter_id,
                    id: p.target_info.id,
                },
                value: 0,
                color_encoding: 0,
                bits_per_color_channel: 0,
            };
            if DisplayConfigGetDeviceInfo(&mut color.header) != 0 {
                continue;
            }
            let is_hdr = (color.value & 0x02) != 0 && (color.value & 0x04) == 0;
            if is_hdr {
                any_hdr = true;
            }
            if has_dev && !target_name.is_empty() {
                let mut src = DisplayConfigSourceDeviceName {
                    header: DisplayConfigDeviceInfoHeader {
                        typ: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                        size: std::mem::size_of::<DisplayConfigSourceDeviceName>() as u32,
                        adapter_id: p.source_info.adapter_id,
                        id: p.source_info.id,
                    },
                    view_gdi_device_name: [0u16; 32],
                };
                if DisplayConfigGetDeviceInfo(&mut src.header) == 0 {
                    let slen = src
                        .view_gdi_device_name
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(src.view_gdi_device_name.len());
                    if src.view_gdi_device_name[..slen].eq(target_name) {
                        matched_any = true;
                        if is_hdr {
                            return true;
                        }
                    }
                }
            }
        }
        if matched_any {
            false
        } else {
            any_hdr
        }
    }
}

/// IEEE 754 binary32 -> binary16 (round-to-nearest-even for finite non-negative HDR values).
fn f32_to_f16(v: f32) -> u16 {
    if v <= 0.0 || v.is_nan() {
        return 0;
    }
    let bits = v.to_bits();
    let exp = ((bits >> 23) & 0xFF) as i32 - 127 + 15;
    let mant = bits & 0x007F_FFFF;
    if exp >= 31 {
        return 0x7BFF; // max finite half
    }
    if exp <= 0 {
        if exp < -10 {
            return 0;
        }
        let sub = (mant | 0x0080_0000) >> (1 - exp);
        let round = (sub >> 12) & 1;
        return ((sub >> 13) + round) as u16;
    }
    let mut h = ((exp as u32) << 10) | (mant >> 13);
    if (mant & 0x0000_1000) != 0 {
        h += 1;
    }
    h.min(0x7BFF) as u16
}

pub fn build_hdr_lut(nits: f32) -> [u16; 256] {
    let scale = nits.clamp(MIN_HDR_NITS, MAX_HDR_NITS) / 80.0;
    let mut t = [0u16; 256];
    for (i, slot) in t.iter_mut().enumerate() {
        let linear = (i as f32 / 255.0).powf(2.2) * scale;
        *slot = f32_to_f16(linear);
    }
    t
}

pub struct HdrPresenter {
    device: *mut c_void,
    ctx: *mut c_void,
    swapchain: *mut c_void, // IDXGISwapChain3
    dcomp_dev: *mut c_void, // IDCompositionDevice
    target: *mut c_void,    // IDCompositionTarget
    visual: *mut c_void,    // IDCompositionVisual
    effect: *mut c_void,    // IDCompositionEffectGroup
    width: i32,
    height: i32,
    nits: f32,
    lut: [u16; 256],
    rgba16f: Vec<u16>,
}

impl HdrPresenter {
    pub fn new(hwnd: HWND, width: i32, height: i32, nits: f32) -> Option<Self> {
        if hwnd.is_null() || width <= 0 || height <= 0 {
            return None;
        }
        let clamped_nits = nits.clamp(MIN_HDR_NITS, MAX_HDR_NITS).round();
        let procs = load_procs()?;
        unsafe {
            let (device, ctx) = create_d3d_device_lean(procs)?;

            let dxgi_dev = com_qi(device, &IID_IDXGIDEVICE);
            if dxgi_dev.is_null() {
                com_release(ctx);
                com_release(device);
                return None;
            }

            let get_adapter: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                vtbl_fn(dxgi_dev, 7);
            let mut adapter: *mut c_void = std::ptr::null_mut();
            if get_adapter(dxgi_dev, &mut adapter) != 0 || adapter.is_null() {
                com_release(dxgi_dev);
                com_release(ctx);
                com_release(device);
                return None;
            }

            let get_parent: unsafe extern "system" fn(
                *mut c_void,
                *const Guid,
                *mut *mut c_void,
            ) -> i32 = vtbl_fn(adapter, 6);
            let mut factory: *mut c_void = std::ptr::null_mut();
            let ok_fac = get_parent(adapter, &IID_IDXGIFACTORY2, &mut factory);
            com_release(adapter);
            if ok_fac != 0 || factory.is_null() {
                com_release(dxgi_dev);
                com_release(ctx);
                com_release(device);
                return None;
            }

            let desc = DxgiSwapChainDesc1 {
                width: width as u32,
                height: height as u32,
                format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                stereo: 0,
                sample_desc: DxgiSampleDesc {
                    count: 1,
                    quality: 0,
                },
                buffer_usage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                buffer_count: 2,
                scaling: DXGI_SCALING_STRETCH,
                swap_effect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                alpha_mode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                flags: 0,
            };
            let create_sc: unsafe extern "system" fn(
                *mut c_void,
                *mut c_void,
                *const DxgiSwapChainDesc1,
                *mut c_void,
                *mut *mut c_void,
            ) -> i32 = vtbl_fn(factory, 24);
            let mut sc1: *mut c_void = std::ptr::null_mut();
            let ok_sc = create_sc(factory, device, &desc, std::ptr::null_mut(), &mut sc1);
            com_release(factory);
            if ok_sc != 0 || sc1.is_null() {
                com_release(dxgi_dev);
                com_release(ctx);
                com_release(device);
                return None;
            }

            let swapchain = com_qi(sc1, &IID_IDXGISWAPCHAIN3);
            com_release(sc1);
            if swapchain.is_null() {
                com_release(dxgi_dev);
                com_release(ctx);
                com_release(device);
                return None;
            }

            let set_cs: unsafe extern "system" fn(*mut c_void, u32) -> i32 =
                vtbl_fn(swapchain, 38);
            if set_cs(swapchain, DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709) != 0 {
                com_release(swapchain);
                com_release(dxgi_dev);
                com_release(ctx);
                com_release(device);
                return None;
            }

            let mut dcomp_dev: *mut c_void = std::ptr::null_mut();
            let ok_dc = (procs.dcomp_create_device)(
                dxgi_dev,
                &IID_IDCOMPOSITIONDEVICE,
                &mut dcomp_dev,
            );
            com_release(dxgi_dev);
            if ok_dc != 0 || dcomp_dev.is_null() {
                com_release(swapchain);
                com_release(ctx);
                com_release(device);
                return None;
            }

            let create_target: unsafe extern "system" fn(
                *mut c_void,
                HWND,
                i32,
                *mut *mut c_void,
            ) -> i32 = vtbl_fn(dcomp_dev, 6);
            let create_visual: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                vtbl_fn(dcomp_dev, 7);
            let create_effect: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                vtbl_fn(dcomp_dev, 23);

            let mut target: *mut c_void = std::ptr::null_mut();
            let mut visual: *mut c_void = std::ptr::null_mut();
            let mut effect: *mut c_void = std::ptr::null_mut();
            if create_target(dcomp_dev, hwnd, 0 /* topmost = FALSE so child EDIT stays visible */, &mut target) != 0
                || create_visual(dcomp_dev, &mut visual) != 0
                || create_effect(dcomp_dev, &mut effect) != 0
                || target.is_null()
                || visual.is_null()
                || effect.is_null()
            {
                com_release(effect);
                com_release(visual);
                com_release(target);
                com_release(dcomp_dev);
                com_release(swapchain);
                com_release(ctx);
                com_release(device);
                return None;
            }

            // IDCompositionVisual: SetEffect = [10], SetContent = [15]
            let set_effect: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 =
                vtbl_fn(visual, 10);
            let set_content: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 =
                vtbl_fn(visual, 15);
            // IDCompositionTarget: SetRoot = [3]
            let set_root: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 =
                vtbl_fn(target, 3);
            // IDCompositionEffectGroup: SetOpacity(float) = [4] (MSVC reverse-order overload)
            let set_opacity: unsafe extern "system" fn(*mut c_void, f32) -> i32 =
                vtbl_fn(effect, 4);
            // IDCompositionDevice: Commit = [3]
            let commit: unsafe extern "system" fn(*mut c_void) -> i32 = vtbl_fn(dcomp_dev, 3);

            let r1 = set_content(visual, swapchain);
            let r2 = set_effect(visual, effect);
            let r3 = set_opacity(effect, 0.0);
            let r4 = set_root(target, visual);
            let r5 = commit(dcomp_dev);
            if r1 < 0 || r2 < 0 || r3 < 0 || r4 < 0 || r5 < 0 {
                let _ = set_root(target, std::ptr::null_mut());
                let _ = commit(dcomp_dev);
                com_release(effect);
                com_release(visual);
                com_release(target);
                com_release(dcomp_dev);
                com_release(swapchain);
                com_release(ctx);
                com_release(device);
                return None;
            }

            Some(Self {
                device,
                ctx,
                swapchain,
                dcomp_dev,
                target,
                visual,
                effect,
                width,
                height,
                nits: clamped_nits,
                lut: build_hdr_lut(clamped_nits),
                rgba16f: Vec::new(),
            })
        }
    }

    pub fn set_nits(&mut self, nits: f32) -> bool {
        let clamped = nits.clamp(MIN_HDR_NITS, MAX_HDR_NITS).round();
        if (clamped - self.nits).abs() < 0.01 {
            return false;
        }
        self.nits = clamped;
        self.lut = build_hdr_lut(clamped);
        true
    }

    pub fn set_opacity(&self, opacity: f32) {
        unsafe {
            let set_opacity: unsafe extern "system" fn(*mut c_void, f32) -> i32 =
                vtbl_fn(self.effect, 4);
            let commit: unsafe extern "system" fn(*mut c_void) -> i32 =
                vtbl_fn(self.dcomp_dev, 3);
            let _ = set_opacity(self.effect, opacity.clamp(0.0, 1.0));
            let _ = commit(self.dcomp_dev);
        }
    }

    pub fn resize(&mut self, width: i32, height: i32) -> bool {
        if width <= 0 || height <= 0 {
            return false;
        }
        if width == self.width && height == self.height {
            return true;
        }
        unsafe {
            // IDXGISwapChain::ResizeBuffers = vtbl[13]
            let resize_bufs: unsafe extern "system" fn(
                *mut c_void,
                u32,
                u32,
                u32,
                u32,
                u32,
            ) -> i32 = vtbl_fn(self.swapchain, 13);
            if resize_bufs(
                self.swapchain,
                0,
                width as u32,
                height as u32,
                DXGI_FORMAT_R16G16B16A16_FLOAT,
                0,
            ) < 0
            {
                return false;
            }
            self.width = width;
            self.height = height;
            true
        }
    }

    pub fn stage_bgra(&mut self, bgra: *const u8, width: i32, height: i32) -> bool {
        if bgra.is_null() || width <= 0 || height <= 0 {
            return false;
        }
        if (width > self.width || height > self.height)
            && !self.resize(width.max(self.width), height.max(self.height))
        {
            return false;
        }
        let needed = (width as usize) * (height as usize) * 4;
        if self.rgba16f.len() != needed {
            self.rgba16f.resize(needed, 0);
        }
        let lut = &self.lut;
        unsafe {
            let src = std::slice::from_raw_parts(bgra, needed);
            let dst = &mut self.rgba16f;
            for (sp, dp) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                dp[0] = lut[sp[2] as usize]; // R
                dp[1] = lut[sp[1] as usize]; // G
                dp[2] = lut[sp[0] as usize]; // B
                dp[3] = ONE_F16;             // A = 1.0 (opaque)
            }

            let get_buf: unsafe extern "system" fn(
                *mut c_void,
                u32,
                *const Guid,
                *mut *mut c_void,
            ) -> i32 = vtbl_fn(self.swapchain, 9);
            let mut backbuf: *mut c_void = std::ptr::null_mut();
            if get_buf(self.swapchain, 0, &IID_ID3D11TEXTURE2D, &mut backbuf) != 0
                || backbuf.is_null()
            {
                return false;
            }

            #[repr(C)]
            struct D3d11Box {
                left: u32,
                top: u32,
                front: u32,
                right: u32,
                bottom: u32,
                back: u32,
            }
            let box_rect = D3d11Box {
                left: 0,
                top: 0,
                front: 0,
                right: width as u32,
                bottom: height as u32,
                back: 1,
            };
            let update_sub: unsafe extern "system" fn(
                *mut c_void,
                *mut c_void,
                u32,
                *const D3d11Box,
                *const c_void,
                u32,
                u32,
            ) = vtbl_fn(self.ctx, 48);
            update_sub(
                self.ctx,
                backbuf,
                0,
                &box_rect,
                self.rgba16f.as_ptr() as *const c_void,
                (width as u32) * 8,
                0,
            );
            com_release(backbuf);

            // ID3D11DeviceContext::Flush = vtbl[111]: submit DMA copy before DwmFlush.
            let flush: unsafe extern "system" fn(*mut c_void) = vtbl_fn(self.ctx, 111);
            flush(self.ctx);
        }
        true
    }

    pub fn flip_staged(&self) -> bool {
        unsafe {
            let present: unsafe extern "system" fn(*mut c_void, u32, u32) -> i32 =
                vtbl_fn(self.swapchain, 8);
            let ok = present(self.swapchain, 0, 0) >= 0;

            let commit: unsafe extern "system" fn(*mut c_void) -> i32 =
                vtbl_fn(self.dcomp_dev, 3);
            let _ = commit(self.dcomp_dev);
            ok
        }
    }

    pub fn present_bgra(&mut self, bgra: *const u8, width: i32, height: i32) -> bool {
        self.stage_bgra(bgra, width, height) && self.flip_staged()
    }
}

impl Drop for HdrPresenter {
    fn drop(&mut self) {
        unsafe {
            if !self.target.is_null() && !self.dcomp_dev.is_null() {
                let set_root: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32 =
                    vtbl_fn(self.target, 3);
                let commit: unsafe extern "system" fn(*mut c_void) -> i32 =
                    vtbl_fn(self.dcomp_dev, 3);
                let _ = set_root(self.target, std::ptr::null_mut());
                let _ = commit(self.dcomp_dev);
            }
            com_release(self.effect);
            com_release(self.visual);
            com_release(self.target);
            com_release(self.dcomp_dev);
            com_release(self.swapchain);
            com_release(self.ctx);
            com_release(self.device);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fp16_and_hdr_lut_values() {
        assert_eq!(f32_to_f16(0.0), 0x0000);
        assert_eq!(f32_to_f16(1.0), 0x3C00);
        let l50 = build_hdr_lut(50.0);
        let l203 = build_hdr_lut(203.0);
        let l1000 = build_hdr_lut(1000.0);
        assert_eq!(l203[0], 0);
        assert!(l203[255] > l203[128] && l203[128] > l203[16]);
        assert!(l50[255] < l203[255] && l203[255] < l1000[255]);
        assert!((l203[255] as i32 - 0x4113).abs() <= 1);
    }

    #[test]
    fn warp_hdr_swapchain_and_dcomp_ok() {
        let procs = load_procs().expect("d3d11/dcomp available");
        unsafe {
            let (device, ctx) = create_d3d_device_lean(procs).expect("WARP D3D11 device");
            let dxgi_dev = com_qi(device, &IID_IDXGIDEVICE);
            assert!(!dxgi_dev.is_null());

            let get_adapter: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                vtbl_fn(dxgi_dev, 7);
            let mut adapter: *mut c_void = std::ptr::null_mut();
            assert_eq!(get_adapter(dxgi_dev, &mut adapter), 0);
            let get_parent: unsafe extern "system" fn(
                *mut c_void,
                *const Guid,
                *mut *mut c_void,
            ) -> i32 = vtbl_fn(adapter, 6);
            let mut factory: *mut c_void = std::ptr::null_mut();
            assert_eq!(get_parent(adapter, &IID_IDXGIFACTORY2, &mut factory), 0);
            com_release(adapter);

            let desc = DxgiSwapChainDesc1 {
                width: 64,
                height: 64,
                format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                stereo: 0,
                sample_desc: DxgiSampleDesc { count: 1, quality: 0 },
                buffer_usage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                buffer_count: 2,
                scaling: DXGI_SCALING_STRETCH,
                swap_effect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                alpha_mode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                flags: 0,
            };
            let create_sc: unsafe extern "system" fn(
                *mut c_void,
                *mut c_void,
                *const DxgiSwapChainDesc1,
                *mut c_void,
                *mut *mut c_void,
            ) -> i32 = vtbl_fn(factory, 24);
            let mut sc1: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_sc(factory, device, &desc, std::ptr::null_mut(), &mut sc1), 0);
            com_release(factory);

            let sc3 = com_qi(sc1, &IID_IDXGISWAPCHAIN3);
            com_release(sc1);
            assert!(!sc3.is_null());
            let set_cs: unsafe extern "system" fn(*mut c_void, u32) -> i32 = vtbl_fn(sc3, 38);
            assert_eq!(set_cs(sc3, DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709), 0);

            let get_buf: unsafe extern "system" fn(
                *mut c_void,
                u32,
                *const Guid,
                *mut *mut c_void,
            ) -> i32 = vtbl_fn(sc3, 9);
            let mut bb: *mut c_void = std::ptr::null_mut();
            assert_eq!(get_buf(sc3, 0, &IID_ID3D11TEXTURE2D, &mut bb), 0);
            let px = vec![ONE_F16; 64 * 64 * 4];
            let update_sub: unsafe extern "system" fn(
                *mut c_void,
                *mut c_void,
                u32,
                *const c_void,
                *const c_void,
                u32,
                u32,
            ) = vtbl_fn(ctx, 48);
            update_sub(ctx, bb, 0, std::ptr::null(), px.as_ptr() as *const c_void, 64 * 8, 0);
            com_release(bb);
            let present: unsafe extern "system" fn(*mut c_void, u32, u32) -> i32 =
                vtbl_fn(sc3, 8);
            assert!(present(sc3, 0, 0) >= 0);

            let mut dcomp_dev: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                (procs.dcomp_create_device)(dxgi_dev, &IID_IDCOMPOSITIONDEVICE, &mut dcomp_dev),
                0
            );
            com_release(dxgi_dev);
            let create_effect: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                vtbl_fn(dcomp_dev, 23);
            let mut effect: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_effect(dcomp_dev, &mut effect), 0);
            let set_opacity: unsafe extern "system" fn(*mut c_void, f32) -> i32 =
                vtbl_fn(effect, 4);
            assert_eq!(set_opacity(effect, 0.5), 0);

            com_release(effect);
            com_release(dcomp_dev);
            com_release(sc3);
            com_release(ctx);
            com_release(device);
        }
    }

    #[test]
    fn hdr_query_does_not_panic() {
        let _ = is_hdr_active_at(100, 100);
    }
}
