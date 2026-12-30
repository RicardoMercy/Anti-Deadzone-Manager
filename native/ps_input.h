// ps_input.h — Native PlayStation (DualSense, DualSense Edge, DualShock 4)
// Raw Input & HID support loaded inside AntiDeadzone.WGI.{x64,x86}.dll (version.dll).
// Native PlayStation HID & Raw Input support inspired by RankFTW's RHI (https://github.com/RankFTW/RHI); cleanly re-implemented and hardened.
//
// Zero static link dependency on hid.dll (resolved dynamically via INIT_ONCE).
// Zero inline code patching (PE IAT pointer replacement only).
//
// Hardened over naive implementations:
//   - Precomputed 256-entry IEEE CRC-32 table (0xA1 BT HID header seed).
//   - Resolves HidD_GetAttributes BEFORE ReadFile and saves/restores GetLastError()
//     so ERROR_IO_PENDING is never clobbered on async HID reads.
//   - Pre-registers overlapped reads before calling ReadFile and atomically claims
//     completion slots to eliminate cross-thread races and double-transforms.
//   - Hooks CloseHandle to evict closed handles immediately (prevents handle-reuse
//     data corruption on regular files/pipes).
//   - Skips FILE_TYPE_DISK and FILE_TYPE_PIPE before issuing any HID IOCTL.
//   - Hooks both GetRawInputData & GetRawInputBuffer, ReadFile, GetOverlappedResult,
//     GetOverlappedResultEx, and matches Windows API Set imports (api-ms-win-core-*,
//     ext-ms-win-ntuser-rawinput-*) in addition to kernel32/kernelbase/user32.
//   - Integrates with Local\AntiDeadzone_BlockInput (0x01 Move Mode, 0x02 Overlay Open).

#pragma once

#include <tlhelp32.h>
#include <stddef.h>
#include <string.h>

enum class PsKind : uint8_t {
    None       = 0,
    DualShock4 = 1,
    DualSense  = 2,
};

struct PsHiddAttributes {
    ULONG  Size;
    USHORT VendorID;
    USHORT ProductID;
    USHORT VersionNumber;
};

typedef BOOLEAN (WINAPI *PFN_HidD_GetAttributes)(HANDLE, PsHiddAttributes*);
typedef UINT    (WINAPI *PFN_GetRawInputData)(HRAWINPUT, UINT, LPVOID, PUINT, UINT);
typedef UINT    (WINAPI *PFN_GetRawInputBuffer)(PRAWINPUT, PUINT, UINT);
typedef BOOL    (WINAPI *PFN_ReadFile)(HANDLE, LPVOID, DWORD, LPDWORD, LPOVERLAPPED);
typedef BOOL    (WINAPI *PFN_GetOverlappedResult)(HANDLE, LPOVERLAPPED, LPDWORD, BOOL);
typedef BOOL    (WINAPI *PFN_GetOverlappedResultEx)(HANDLE, LPOVERLAPPED, LPDWORD, DWORD, BOOL);
typedef BOOL    (WINAPI *PFN_CloseHandle)(HANDLE);

static INIT_ONCE g_psCrcInit = INIT_ONCE_STATIC_INIT;
static uint32_t  g_psCrcTable[256] = {};

static BOOL CALLBACK InitPsCrcTable(PINIT_ONCE, PVOID, PVOID*) {
    for (uint32_t i = 0; i < 256; ++i) {
        uint32_t c = i;
        for (int b = 0; b < 8; ++b) {
            c = (c & 1u) ? ((c >> 1) ^ 0xEDB88320u) : (c >> 1);
        }
        g_psCrcTable[i] = c;
    }
    return TRUE;
}

static inline uint32_t PsBtHidCrc32(const uint8_t* report, DWORD bodyLen) {
    InitOnceExecuteOnce(&g_psCrcInit, InitPsCrcTable, NULL, NULL);
    uint32_t crc = 0xFFFFFFFFu;
    crc = g_psCrcTable[(crc ^ 0xA1u) & 0xFFu] ^ (crc >> 8);
    for (DWORD i = 0; i < bodyLen; ++i) {
        crc = g_psCrcTable[(crc ^ report[i]) & 0xFFu] ^ (crc >> 8);
    }
    return ~crc;
}

static inline PsKind IdentifySonyPid(USHORT vid, USHORT pid) {
    if (vid != 0x054Cu) return PsKind::None;
    switch (pid) {
    case 0x05C4u: // DualShock 4 v1
    case 0x09CCu: // DualShock 4 v2
    case 0x0BA0u: // DualShock 4 USB wireless adaptor
        return PsKind::DualShock4;
    case 0x0CE6u: // DualSense
    case 0x0DF2u: // DualSense Edge
        return PsKind::DualSense;
    default:
        return PsKind::None;
    }
}

static inline void TransformPsStickPair(uint8_t& rx, uint8_t& ry, float antiDz, float buffer, int shape) {
    if (antiDz <= 0.0f) return;
    double nx = (rx == 128) ? 0.0 : (rx < 128 ? ((double)rx - 128.0) / 128.0 : ((double)rx - 128.0) / 127.0);
    double ny = (ry == 128) ? 0.0 : (ry < 128 ? ((double)ry - 128.0) / 128.0 : ((double)ry - 128.0) / 127.0);
    ApplySteamAntiDeadzoneD(&nx, &ny, (double)antiDz, (double)buffer, shape);
    rx = (nx == 0.0) ? 128 : (uint8_t)ClampD(floor(128.0 + nx * (nx < 0.0 ? 128.0 : 127.0) + 0.5), 0.0, 255.0);
    ry = (ny == 0.0) ? 128 : (uint8_t)ClampD(floor(128.0 + ny * (ny < 0.0 ? 128.0 : 127.0) + 0.5), 0.0, 255.0);
}

static inline bool TransformPlayStationReport(
    PsKind kind,
    uint8_t* report,
    DWORD len,
    const AntiDeadzoneConfig& cfg,
    LONG blockMask)
{
    if (kind == PsKind::None || !report || len < 10) return false;
    if (blockMask == 0 && (!cfg.enabled || (cfg.leftAntiDz <= 0.0f && cfg.rightAntiDz <= 0.0f))) {
        return false;
    }

    const uint8_t id = report[0];
    DWORD stickOff = 0;
    DWORD btnOff   = 0;
    DWORD trigOff  = 0;
    bool  isBtExt  = false;

    if (kind == PsKind::DualShock4) {
        if (id == 0x01u) {
            stickOff = 1; btnOff = 5; trigOff = 8;
        } else if (id == 0x11u && len >= 12) {
            stickOff = 3; btnOff = 7; trigOff = 10; isBtExt = true;
        } else {
            return false;
        }
    } else {
        if (id == 0x01u) {
            stickOff = 1;
            if (len == 64) {
                // DualSense USB full report (always 64 bytes)
                trigOff = 5; btnOff = 8;
            } else {
                // DualSense Bluetooth simple report (10..78 bytes) uses DS4 layout
                btnOff = 5; trigOff = 8;
            }
        } else if (id == 0x31u && len >= 12) {
            stickOff = 2; trigOff = 6; btnOff = 9; isBtExt = true;
        } else {
            return false;
        }
    }

    if (stickOff + 4 > len) return false;

    // Check trailing Bluetooth HID CRC-32 BEFORE modifying any byte.
    bool updateCrc = false;
    if (isBtExt && len >= 78) {
        uint32_t existingCrc = 0;
        memcpy(&existingCrc, report + 74, sizeof(existingCrc));
        updateCrc = (existingCrc == PsBtHidCrc32(report, 74));
    }

    if (blockMask & 0x01) {
        // Move Mode: center sticks, release buttons/dpad/triggers.
        report[stickOff + 0] = 0x80;
        report[stickOff + 1] = 0x80;
        report[stickOff + 2] = 0x80;
        report[stickOff + 3] = 0x80;
        if (btnOff + 3 <= len) {
            report[btnOff + 0] = 0x08; // dpad neutral
            report[btnOff + 1] = 0x00;
            report[btnOff + 2] = 0x00;
        }
        if (trigOff + 2 <= len) {
            report[trigOff + 0] = 0x00;
            report[trigOff + 1] = 0x00;
        }
    } else {
        if (blockMask & 0x02) {
            // Overlay open: block buttons/dpad/triggers while keeping sticks live.
            if (btnOff + 3 <= len) {
                report[btnOff + 0] = 0x08;
                report[btnOff + 1] = 0x00;
                report[btnOff + 2] = 0x00;
            }
            if (trigOff + 2 <= len) {
                report[trigOff + 0] = 0x00;
                report[trigOff + 1] = 0x00;
            }
        }
        if (cfg.enabled) {
            TransformPsStickPair(report[stickOff + 0], report[stickOff + 1], cfg.leftAntiDz,  cfg.leftBuffer,  cfg.shape);
            TransformPsStickPair(report[stickOff + 2], report[stickOff + 3], cfg.rightAntiDz, cfg.rightBuffer, cfg.shape);
        }
    }

    if (updateCrc) {
        uint32_t nextCrc = PsBtHidCrc32(report, 74);
        memcpy(report + 74, &nextCrc, sizeof(nextCrc));
    }
    return true;
}

// --- Dynamic hid.dll resolution (zero static import) ---

static INIT_ONCE              g_psHidInit    = INIT_ONCE_STATIC_INIT;
static PFN_HidD_GetAttributes g_pHidGetAttrs = NULL;

static BOOL CALLBACK LoadPsHidApi(PINIT_ONCE, PVOID, PVOID*) {
    HMODULE hHid = GetModuleHandleW(L"hid.dll");
    if (!hHid) {
        hHid = LoadLibraryExW(L"hid.dll", NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
    if (hHid) {
        g_pHidGetAttrs = (PFN_HidD_GetAttributes)GetProcAddress(hHid, "HidD_GetAttributes");
    }
    return TRUE;
}

static bool PsQueryHidAttributes(HANDLE hFile, PsHiddAttributes* attrs) {
    InitOnceExecuteOnce(&g_psHidInit, LoadPsHidApi, NULL, NULL);
    if (!g_pHidGetAttrs) return false;
    return g_pHidGetAttrs(hFile, attrs) != FALSE;
}

// --- Original API pointers & caches ---

static PFN_GetRawInputData       g_origGetRawInputData       = NULL;
static PFN_GetRawInputBuffer     g_origGetRawInputBuffer     = NULL;
static PFN_ReadFile              g_origReadFile              = NULL;
static PFN_GetOverlappedResult   g_origGetOverlappedResult   = NULL;
static PFN_GetOverlappedResultEx g_origGetOverlappedResultEx = NULL;
static PFN_CloseHandle           g_origCloseHandle           = NULL;

struct PsRawDevCache {
    HANDLE dev;
    PsKind kind;
    bool   valid;
};

struct PsHidHandleCache {
    HANDLE file;
    PsKind kind;
    bool   valid;
};

struct PsPendingRead {
    HANDLE        file;
    LPOVERLAPPED  ov;
    uint8_t*      buf;
    PsKind        kind;
    volatile LONG active;
};

static SRWLOCK          g_psLock           = SRWLOCK_INIT;
static PsRawDevCache    g_psRawCache[32]   = {};
static unsigned         g_psRawCursor      = 0;
static volatile LONG    g_psRawHighWater   = 0;
static PsHidHandleCache g_psHidCache[128]  = {};
static unsigned         g_psHidCursor      = 0;
static unsigned         g_psHidHighWater   = 0;
static volatile LONG    g_psHidValidCount  = 0;
static PsPendingRead    g_psPending[64]    = {};
static volatile LONG    g_psPendingCount   = 0;
static volatile LONG64  g_psHandleBloom    = 0;
static volatile LONG    g_psLoggedHit      = 0;

static inline uint64_t PsHandleBit(HANDLE h) {
    return 1ULL << (((uintptr_t)h >> 2) & 63u);
}

static void PsRebuildHandleBloomLocked() {
    uint64_t mask = 0;
    unsigned hw = 0;
    for (unsigned i = 0; i < _countof(g_psHidCache); ++i) {
        if (g_psHidCache[i].valid) {
            mask |= PsHandleBit(g_psHidCache[i].file);
            hw = i + 1;
        }
    }
    g_psHidHighWater = hw;
    for (unsigned i = 0; i < _countof(g_psPending); ++i) {
        if (g_psPending[i].active) {
            mask |= PsHandleBit(g_psPending[i].file);
        }
    }
    InterlockedExchange64(&g_psHandleBloom, (LONG64)mask);
}

static bool PsProcessReport(PsKind kind, uint8_t* report, DWORD len) {
    if (kind == PsKind::None || !report || len < 10) return false;
    LONG blockMask = GetOverlayBlockMask();
    ReloadConfigIfNeeded(false);
    AntiDeadzoneConfig cfg = GetEffectiveConfig();

    bool ok = TransformPlayStationReport(kind, report, len, cfg, blockMask);
    if (ok && InterlockedCompareExchange(&g_psLoggedHit, 1, 0) == 0 && cfg.logEnabled) {
        wchar_t msg[192];
        _snwprintf_s(msg, _countof(msg), _TRUNCATE,
                     L"[AntiDeadzone.WGI] PlayStation %s report active (id=0x%02X len=%u)",
                     kind == PsKind::DualSense ? L"DualSense" : L"DualShock4",
                     (unsigned)report[0], (unsigned)len);
        WriteLog(msg);
    }
    return ok;
}

static PsKind PsLookupRawDevice(HANDLE hDevice) {
    if (!hDevice) return PsKind::None;
    LONG rawHw = ReadAtomic32(&g_psRawHighWater);
    if (rawHw > 0) {
        AcquireSRWLockShared(&g_psLock);
        unsigned hw = (unsigned)ReadAtomic32(&g_psRawHighWater);
        for (unsigned i = 0; i < hw; ++i) {
            if (g_psRawCache[i].valid && g_psRawCache[i].dev == hDevice) {
                PsKind k = g_psRawCache[i].kind;
                ReleaseSRWLockShared(&g_psLock);
                return k;
            }
        }
        ReleaseSRWLockShared(&g_psLock);
    }

    RID_DEVICE_INFO info = {};
    info.cbSize = sizeof(info);
    UINT sz = sizeof(info);
    PsKind kind = PsKind::None;
    if (GetRawInputDeviceInfoW(hDevice, RIDI_DEVICEINFO, &info, &sz) != (UINT)-1 &&
        info.dwType == RIM_TYPEHID) {
        kind = IdentifySonyPid((USHORT)info.hid.dwVendorId, (USHORT)info.hid.dwProductId);
    }

    AcquireSRWLockExclusive(&g_psLock);
    bool updated = false;
    unsigned hw = (unsigned)ReadAtomic32(&g_psRawHighWater);
    for (unsigned i = 0; i < hw; ++i) {
        if (g_psRawCache[i].valid && g_psRawCache[i].dev == hDevice) {
            g_psRawCache[i].kind = kind;
            updated = true;
            break;
        }
    }
    if (!updated) {
        unsigned slot = g_psRawCursor++ % _countof(g_psRawCache);
        g_psRawCache[slot].dev   = hDevice;
        g_psRawCache[slot].kind  = kind;
        g_psRawCache[slot].valid = true;
        if ((LONG)(slot + 1) > g_psRawHighWater) {
            g_psRawHighWater = (LONG)(slot + 1);
        }
    }
    ReleaseSRWLockExclusive(&g_psLock);
    return kind;
}

static PsKind PsLookupHidHandle(HANDLE hFile) {
    if (!hFile || hFile == INVALID_HANDLE_VALUE) return PsKind::None;
    if (ReadAtomic32(&g_psHidValidCount) > 0) {
        AcquireSRWLockShared(&g_psLock);
        unsigned hw = g_psHidHighWater;
        for (unsigned i = 0; i < hw; ++i) {
            if (g_psHidCache[i].valid && g_psHidCache[i].file == hFile) {
                PsKind k = g_psHidCache[i].kind;
                ReleaseSRWLockShared(&g_psLock);
                return k;
            }
        }
        ReleaseSRWLockShared(&g_psLock);
    }

    // Skip disk files and pipes before issuing any HID IOCTL or polluting the cache.
    DWORD ft = GetFileType(hFile);
    if (ft == FILE_TYPE_DISK || ft == FILE_TYPE_PIPE) {
        return PsKind::None;
    }

    PsKind kind = PsKind::None;
    PsHiddAttributes attrs = {};
    attrs.Size = sizeof(attrs);
    if (PsQueryHidAttributes(hFile, &attrs)) {
        kind = IdentifySonyPid(attrs.VendorID, attrs.ProductID);
    }

    AcquireSRWLockExclusive(&g_psLock);
    bool updated = false;
    for (unsigned i = 0; i < g_psHidHighWater; ++i) {
        if (g_psHidCache[i].valid && g_psHidCache[i].file == hFile) {
            g_psHidCache[i].kind = kind;
            updated = true;
            break;
        }
    }
    if (!updated) {
        unsigned slot = g_psHidCursor++ % _countof(g_psHidCache);
        bool replacedValid = g_psHidCache[slot].valid;
        if (!replacedValid) {
            InterlockedIncrement(&g_psHidValidCount);
        }
        g_psHidCache[slot].file  = hFile;
        g_psHidCache[slot].kind  = kind;
        g_psHidCache[slot].valid = true;
        if (slot + 1 > g_psHidHighWater) {
            g_psHidHighWater = slot + 1;
        }
        if (replacedValid) {
            PsRebuildHandleBloomLocked();
        } else {
            InterlockedOr64(&g_psHandleBloom, (LONG64)PsHandleBit(hFile));
        }
    }
    ReleaseSRWLockExclusive(&g_psLock);
    return kind;
}

static void PsEvictHidHandle(HANDLE hFile) {
    if (!hFile || hFile == INVALID_HANDLE_VALUE) return;
    if (ReadAtomic32(&g_psHidValidCount) == 0 &&
        ReadAtomic32(&g_psPendingCount) == 0) {
        return;
    }
    // Lock-free 64-bit bloom filter fast path (~97% of non-HID CloseHandle calls exit in 2 ops).
    if (((uint64_t)ReadAtomic64(&g_psHandleBloom) & PsHandleBit(hFile)) == 0) {
        return;
    }
    // Shared check before taking exclusive lock.
    bool found = false;
    AcquireSRWLockShared(&g_psLock);
    unsigned hw = g_psHidHighWater;
    for (unsigned i = 0; i < hw; ++i) {
        if (g_psHidCache[i].valid && g_psHidCache[i].file == hFile) {
            found = true;
            break;
        }
    }
    if (!found && ReadAtomic32(&g_psPendingCount) > 0) {
        for (unsigned i = 0; i < _countof(g_psPending); ++i) {
            if (g_psPending[i].active && g_psPending[i].file == hFile) {
                found = true;
                break;
            }
        }
    }
    ReleaseSRWLockShared(&g_psLock);
    if (!found) return;

    AcquireSRWLockExclusive(&g_psLock);
    bool removed = false;
    for (unsigned i = 0; i < g_psHidHighWater; ++i) {
        if (g_psHidCache[i].valid && g_psHidCache[i].file == hFile) {
            g_psHidCache[i].valid = false;
            g_psHidCache[i].file  = NULL;
            g_psHidCache[i].kind  = PsKind::None;
            InterlockedDecrement(&g_psHidValidCount);
            removed = true;
        }
    }
    for (unsigned i = 0; i < _countof(g_psPending); ++i) {
        if (g_psPending[i].active && g_psPending[i].file == hFile) {
            g_psPending[i].active = 0;
            g_psPending[i].file   = NULL;
            g_psPending[i].ov     = NULL;
            g_psPending[i].buf    = NULL;
            g_psPending[i].kind   = PsKind::None;
            InterlockedDecrement(&g_psPendingCount);
            removed = true;
        }
    }
    if (removed) {
        PsRebuildHandleBloomLocked();
    }
    ReleaseSRWLockExclusive(&g_psLock);
}

static void PsRegisterPending(HANDLE hFile, LPOVERLAPPED ov, uint8_t* buf, PsKind kind) {
    AcquireSRWLockExclusive(&g_psLock);
    int freeIdx = -1;
    for (unsigned i = 0; i < _countof(g_psPending); ++i) {
        if (g_psPending[i].active && g_psPending[i].file == hFile && g_psPending[i].ov == ov) {
            g_psPending[i].buf  = buf;
            g_psPending[i].kind = kind;
            ReleaseSRWLockExclusive(&g_psLock);
            return;
        }
        if (freeIdx < 0 && !g_psPending[i].active) {
            freeIdx = (int)i;
        }
    }
    if (freeIdx >= 0) {
        g_psPending[freeIdx].file   = hFile;
        g_psPending[freeIdx].ov     = ov;
        g_psPending[freeIdx].buf    = buf;
        g_psPending[freeIdx].kind   = kind;
        g_psPending[freeIdx].active = 1;
        InterlockedIncrement(&g_psPendingCount);
        InterlockedOr64(&g_psHandleBloom, (LONG64)PsHandleBit(hFile));
    }
    ReleaseSRWLockExclusive(&g_psLock);
}

static bool PsConsumePending(HANDLE hFile, LPOVERLAPPED ov, uint8_t** outBuf, PsKind* outKind) {
    if (ReadAtomic32(&g_psPendingCount) == 0) return false;
    bool hit = false;
    AcquireSRWLockExclusive(&g_psLock);
    for (unsigned i = 0; i < _countof(g_psPending); ++i) {
        if (g_psPending[i].active && g_psPending[i].file == hFile && g_psPending[i].ov == ov) {
            if (outBuf)  *outBuf  = g_psPending[i].buf;
            if (outKind) *outKind = g_psPending[i].kind;
            g_psPending[i].active = 0;
            g_psPending[i].file   = NULL;
            g_psPending[i].ov     = NULL;
            g_psPending[i].buf    = NULL;
            g_psPending[i].kind   = PsKind::None;
            InterlockedDecrement(&g_psPendingCount);
            hit = true;
            break;
        }
    }
    ReleaseSRWLockExclusive(&g_psLock);
    return hit;
}

static void PsCancelPending(HANDLE hFile, LPOVERLAPPED ov) {
    PsConsumePending(hFile, ov, NULL, NULL);
}

// --- IAT Hook Implementations ---

static void PsTransformRawInputBlock(RAWINPUT* raw, size_t maxBlockBytes) {
    const size_t hdrSize = offsetof(RAWINPUT, data.hid.bRawData);
    if (!raw || maxBlockBytes < hdrSize) return;
    if (raw->header.dwType != RIM_TYPEHID) return;
    if (raw->data.hid.dwSizeHid < 10 || raw->data.hid.dwCount == 0) return;
    PsKind kind = PsLookupRawDevice(raw->header.hDevice);
    if (kind == PsKind::None) return;

    const size_t avail = maxBlockBytes - hdrSize;
    const DWORD stride = raw->data.hid.dwSizeHid;
    const DWORD count  = raw->data.hid.dwCount;
    for (DWORD i = 0; i < count; ++i) {
        size_t off = (size_t)i * (size_t)stride;
        if (off + stride > avail) break;
        PsProcessReport(kind, raw->data.hid.bRawData + off, stride);
    }
}

static UINT WINAPI Hook_GetRawInputData(HRAWINPUT hRawInput, UINT uiCommand, LPVOID pData, PUINT pcbSize, UINT cbSizeHeader) {
    PFN_GetRawInputData orig = g_origGetRawInputData;
    if (!orig) return (UINT)-1;
    UINT res = orig(hRawInput, uiCommand, pData, pcbSize, cbSizeHeader);
    if (res == (UINT)-1 || uiCommand != RID_INPUT || !pData || res < sizeof(RAWINPUTHEADER)) {
        return res;
    }
    PsTransformRawInputBlock((RAWINPUT*)pData, (size_t)res);
    return res;
}

#if !defined(_WIN64)
static INIT_ONCE g_psRawAlignInit = INIT_ONCE_STATIC_INIT;
static size_t    g_psRawAlign     = sizeof(void*);

static BOOL CALLBACK InitPsRawAlign(PINIT_ONCE, PVOID, PVOID*) {
    BOOL wow64 = FALSE;
    g_psRawAlign = (IsWow64Process(GetCurrentProcess(), &wow64) && wow64) ? 8 : 4;
    return TRUE;
}
#endif

static inline size_t PsRawInputBufferAlign() {
#if defined(_WIN64)
    return 8;
#else
    InitOnceExecuteOnce(&g_psRawAlignInit, InitPsRawAlign, NULL, NULL);
    return g_psRawAlign;
#endif
}

static UINT WINAPI Hook_GetRawInputBuffer(PRAWINPUT pData, PUINT pcbSize, UINT cbSizeHeader) {
    PFN_GetRawInputBuffer orig = g_origGetRawInputBuffer;
    if (!orig) return (UINT)-1;
    UINT res = orig(pData, pcbSize, cbSizeHeader);
    if (res == (UINT)-1 || res == 0 || !pData || !pcbSize || *pcbSize < sizeof(RAWINPUTHEADER)) {
        return res;
    }
    uint8_t* start = (uint8_t*)pData;
    uint8_t* limit = start + *pcbSize;
    PRAWINPUT cur = pData;
    const size_t align = PsRawInputBufferAlign();
    for (UINT i = 0; i < res; ++i) {
        uint8_t* ptr = (uint8_t*)cur;
        if (ptr < start || ptr + sizeof(RAWINPUTHEADER) > limit) break;
        size_t blockSize = (size_t)(limit - ptr);
        if (cur->header.dwSize >= sizeof(RAWINPUTHEADER) && cur->header.dwSize <= blockSize) {
            blockSize = cur->header.dwSize;
        }
        PsTransformRawInputBlock(cur, blockSize);
        if (cur->header.dwSize < sizeof(RAWINPUTHEADER)) break;
        const size_t adv = ((size_t)cur->header.dwSize + align - 1) & ~(align - 1);
        if (adv < sizeof(RAWINPUTHEADER) || (size_t)(limit - ptr) <= adv) break;
        cur = (PRAWINPUT)(ptr + adv);
    }
    return res;
}

static BOOL WINAPI Hook_ReadFile(HANDLE hFile, LPVOID lpBuffer, DWORD nNumberOfBytesToRead, LPDWORD lpNumberOfBytesRead, LPOVERLAPPED lpOverlapped) {
    PFN_ReadFile orig = g_origReadFile;
    if (!orig) return FALSE;

    // Fast path: HID input reports are 10..547 bytes (DS4 Bluetooth InputReportByteLength=547);
    // ceiling of 1024 still skips all 4 KB+ disk/asset reads.
    if (!lpBuffer || nNumberOfBytesToRead < 10 || nNumberOfBytesToRead > 1024) {
        return orig(hFile, lpBuffer, nNumberOfBytesToRead, lpNumberOfBytesRead, lpOverlapped);
    }

    // Resolve handle BEFORE ReadFile so HidD_GetAttributes can never clobber GetLastError().
    PsKind kind = PsLookupHidHandle(hFile);
    if (kind == PsKind::None) {
        return orig(hFile, lpBuffer, nNumberOfBytesToRead, lpNumberOfBytesRead, lpOverlapped);
    }

    // Pre-register overlapped read BEFORE ReadFile to eliminate cross-thread races.
    if (lpOverlapped) {
        PsRegisterPending(hFile, lpOverlapped, (uint8_t*)lpBuffer, kind);
    }

    BOOL ok = orig(hFile, lpBuffer, nNumberOfBytesToRead, lpNumberOfBytesRead, lpOverlapped);
    DWORD err = GetLastError();

    if (ok) {
        bool shouldTransform = true;
        if (lpOverlapped) {
            shouldTransform = PsConsumePending(hFile, lpOverlapped, NULL, NULL);
        }
        if (shouldTransform) {
            DWORD got = lpNumberOfBytesRead
                ? *lpNumberOfBytesRead
                : (lpOverlapped ? (DWORD)lpOverlapped->InternalHigh : nNumberOfBytesToRead);
            PsProcessReport(kind, (uint8_t*)lpBuffer, got);
        }
    } else if (lpOverlapped && err != ERROR_IO_PENDING) {
        PsCancelPending(hFile, lpOverlapped);
    }

    SetLastError(err);
    return ok;
}

static BOOL WINAPI Hook_GetOverlappedResult(HANDLE hFile, LPOVERLAPPED lpOverlapped, LPDWORD lpNumberOfBytesTransferred, BOOL bWait) {
    PFN_GetOverlappedResult orig = g_origGetOverlappedResult;
    if (!orig) return FALSE;
    BOOL ok = orig(hFile, lpOverlapped, lpNumberOfBytesTransferred, bWait);
    DWORD err = GetLastError();

    if (ok && lpOverlapped && lpNumberOfBytesTransferred && *lpNumberOfBytesTransferred >= 10) {
        uint8_t* buf = NULL;
        PsKind kind = PsKind::None;
        if (PsConsumePending(hFile, lpOverlapped, &buf, &kind)) {
            PsProcessReport(kind, buf, *lpNumberOfBytesTransferred);
        }
    }

    SetLastError(err);
    return ok;
}

static BOOL WINAPI Hook_GetOverlappedResultEx(HANDLE hFile, LPOVERLAPPED lpOverlapped, LPDWORD lpNumberOfBytesTransferred, DWORD dwMilliseconds, BOOL bAlertable) {
    PFN_GetOverlappedResultEx orig = g_origGetOverlappedResultEx;
    if (!orig) return FALSE;
    BOOL ok = orig(hFile, lpOverlapped, lpNumberOfBytesTransferred, dwMilliseconds, bAlertable);
    DWORD err = GetLastError();

    if (ok && lpOverlapped && lpNumberOfBytesTransferred && *lpNumberOfBytesTransferred >= 10) {
        uint8_t* buf = NULL;
        PsKind kind = PsKind::None;
        if (PsConsumePending(hFile, lpOverlapped, &buf, &kind)) {
            PsProcessReport(kind, buf, *lpNumberOfBytesTransferred);
        }
    }

    SetLastError(err);
    return ok;
}

static BOOL WINAPI Hook_CloseHandle(HANDLE hObject) {
    PsEvictHidHandle(hObject);
    PFN_CloseHandle orig = g_origCloseHandle;
    return orig ? orig(hObject) : FALSE;
}

// --- PE IAT Patching ---

static bool PsIsWindowsSystemPath(const wchar_t* fullPath) {
    if (!fullPath || !fullPath[0]) return true;
    wchar_t winDir[MAX_PATH] = {};
    UINT n = GetWindowsDirectoryW(winDir, MAX_PATH);
    if (n > 0 && n < MAX_PATH) {
        if (_wcsnicmp(fullPath, winDir, n) == 0 && (fullPath[n] == L'\\' || fullPath[n] == L'/')) {
            return true;
        }
    }
    return false;
}

static bool PsIsKnownInputDllName(const wchar_t* baseName) {
    if (!baseName) return false;
    static const wchar_t* const kKnown[] = {
        L"SDL2.dll",
        L"SDL3.dll",
        L"hidapi.dll",
        L"libScePad.dll",
        L"libScePad_x64.dll",
        L"UnityPlayer.dll",
        L"GameAssembly.dll",
    };
    for (size_t i = 0; i < _countof(kKnown); ++i) {
        if (_wcsicmp(baseName, kKnown[i]) == 0) return true;
    }
    return false;
}

static bool PsIsPathInDir(const wchar_t* fullPath, const wchar_t* dir) {
    if (!fullPath || !dir || !dir[0]) return false;
    size_t len = wcslen(dir);
    if (_wcsnicmp(fullPath, dir, len) != 0) return false;
    return fullPath[len] == L'\\' || fullPath[len] == L'/';
}

static bool PsStartsWithI(const char* s, const char* prefix) {
    return _strnicmp(s, prefix, strlen(prefix)) == 0;
}

static bool PsMatchImportTarget(const char* modName, const char* funcName, void** outReplacement, void*** outSaved) {
    if (!modName || !funcName) return false;
    bool isUser32 = (_stricmp(modName, "user32.dll") == 0) ||
                    PsStartsWithI(modName, "ext-ms-win-ntuser-rawinput-");
    bool isFile   = (_stricmp(modName, "kernel32.dll") == 0) ||
                    (_stricmp(modName, "kernelbase.dll") == 0) ||
                    PsStartsWithI(modName, "api-ms-win-core-file-l1-");
    bool isIo     = (_stricmp(modName, "kernel32.dll") == 0) ||
                    (_stricmp(modName, "kernelbase.dll") == 0) ||
                    PsStartsWithI(modName, "api-ms-win-core-io-l1-");
    bool isHandle = (_stricmp(modName, "kernel32.dll") == 0) ||
                    (_stricmp(modName, "kernelbase.dll") == 0) ||
                    PsStartsWithI(modName, "api-ms-win-core-handle-l1-");

    if (isUser32 && strcmp(funcName, "GetRawInputData") == 0) {
        *outReplacement = (void*)&Hook_GetRawInputData;
        *outSaved       = (void**)&g_origGetRawInputData;
        return true;
    }
    if (isUser32 && strcmp(funcName, "GetRawInputBuffer") == 0) {
        *outReplacement = (void*)&Hook_GetRawInputBuffer;
        *outSaved       = (void**)&g_origGetRawInputBuffer;
        return true;
    }
    if (isFile && strcmp(funcName, "ReadFile") == 0) {
        *outReplacement = (void*)&Hook_ReadFile;
        *outSaved       = (void**)&g_origReadFile;
        return true;
    }
    if (isIo && strcmp(funcName, "GetOverlappedResult") == 0) {
        *outReplacement = (void*)&Hook_GetOverlappedResult;
        *outSaved       = (void**)&g_origGetOverlappedResult;
        return true;
    }
    if (isIo && strcmp(funcName, "GetOverlappedResultEx") == 0) {
        *outReplacement = (void*)&Hook_GetOverlappedResultEx;
        *outSaved       = (void**)&g_origGetOverlappedResultEx;
        return true;
    }
    if (isHandle && strcmp(funcName, "CloseHandle") == 0) {
        *outReplacement = (void*)&Hook_CloseHandle;
        *outSaved       = (void**)&g_origCloseHandle;
        return true;
    }
    return false;
}

static void PsEnsureOrigPointers();

static bool PsPatchThunkTable(
    uint8_t* base,
    DWORD imageSize,
    const char* modName,
    IMAGE_THUNK_DATA* orig,
    IMAGE_THUNK_DATA* thunk,
    bool isDelay)
{
    bool patchedAny = false;
    for (; orig->u1.AddressOfData; ++orig, ++thunk) {
        if (IMAGE_SNAP_BY_ORDINAL(orig->u1.Ordinal)) continue;
        IMAGE_IMPORT_BY_NAME* byName = (IMAGE_IMPORT_BY_NAME*)(base + orig->u1.AddressOfData);
        void* replacement = NULL;
        void** savedOrig  = NULL;
        if (!PsMatchImportTarget(modName, (const char*)byName->Name, &replacement, &savedOrig)) {
            continue;
        }
        void** slot = (void**)&thunk->u1.Function;
        void* current = *slot;
        if (!current || current == replacement) continue;
        bool isUnresolvedDelayStub = isDelay &&
            ((uint8_t*)current >= base && (uint8_t*)current < base + imageSize);
        if (isUnresolvedDelayStub) {
            if (*savedOrig == NULL) PsEnsureOrigPointers();
        } else {
            InterlockedCompareExchangePointer(savedOrig, current, NULL);
        }
        if (*savedOrig == NULL) continue;
        DWORD prev = 0;
        if (VirtualProtect(slot, sizeof(*slot), PAGE_READWRITE, &prev)) {
            InterlockedCompareExchangePointer(slot, replacement, current);
            VirtualProtect(slot, sizeof(*slot), prev, &prev);
            patchedAny = true;
        }
    }
    return patchedAny;
}

static bool PsPatchModuleIat(HMODULE mod) {
    if (!mod) return false;
    HMODULE hSelf = NULL;
    GetModuleHandleExW(
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        (LPCWSTR)&PsPatchModuleIat,
        &hSelf);
    if (mod == hSelf) return false;

    uint8_t* base = (uint8_t*)mod;
    IMAGE_DOS_HEADER* dos = (IMAGE_DOS_HEADER*)base;
    if (dos->e_magic != IMAGE_DOS_SIGNATURE) return false;
    IMAGE_NT_HEADERS* nt = (IMAGE_NT_HEADERS*)(base + dos->e_lfanew);
    if (nt->Signature != IMAGE_NT_SIGNATURE) return false;
    const DWORD imageSize = nt->OptionalHeader.SizeOfImage;

    bool patchedAny = false;
    const IMAGE_DATA_DIRECTORY& dir = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_IMPORT];
    if (dir.VirtualAddress && dir.Size) {
        IMAGE_IMPORT_DESCRIPTOR* imp = (IMAGE_IMPORT_DESCRIPTOR*)(base + dir.VirtualAddress);
        for (; imp->Name; ++imp) {
            const char* modName = (const char*)(base + imp->Name);
            if (!imp->OriginalFirstThunk || !imp->FirstThunk) continue;
            IMAGE_THUNK_DATA* orig  = (IMAGE_THUNK_DATA*)(base + imp->OriginalFirstThunk);
            IMAGE_THUNK_DATA* thunk = (IMAGE_THUNK_DATA*)(base + imp->FirstThunk);
            if (PsPatchThunkTable(base, imageSize, modName, orig, thunk, false)) {
                patchedAny = true;
            }
        }
    }

    const IMAGE_DATA_DIRECTORY& delayDir = nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT];
    if (delayDir.VirtualAddress && delayDir.Size >= sizeof(IMAGE_DELAYLOAD_DESCRIPTOR)) {
        const IMAGE_DELAYLOAD_DESCRIPTOR* d = (const IMAGE_DELAYLOAD_DESCRIPTOR*)(base + delayDir.VirtualAddress);
        for (; d->DllNameRVA != 0; ++d) {
            if (!(d->Attributes.AllAttributes & 1)) continue; // skip legacy VA-based descriptors
            if (!d->ImportNameTableRVA || !d->ImportAddressTableRVA) continue;
            const char* modName = (const char*)(base + d->DllNameRVA);
            IMAGE_THUNK_DATA* orig  = (IMAGE_THUNK_DATA*)(base + d->ImportNameTableRVA);
            IMAGE_THUNK_DATA* thunk = (IMAGE_THUNK_DATA*)(base + d->ImportAddressTableRVA);
            if (PsPatchThunkTable(base, imageSize, modName, orig, thunk, true)) {
                patchedAny = true;
            }
        }
    }

    if (patchedAny) {
        PinSelfOnce();
    }
    return patchedAny;
}

static void PsEnsureOrigPointers() {
    HMODULE user32   = GetModuleHandleW(L"user32.dll");
    HMODULE kernel32 = GetModuleHandleW(L"kernel32.dll");
    if (user32) {
        if (!g_origGetRawInputData)
            g_origGetRawInputData = (PFN_GetRawInputData)GetProcAddress(user32, "GetRawInputData");
        if (!g_origGetRawInputBuffer)
            g_origGetRawInputBuffer = (PFN_GetRawInputBuffer)GetProcAddress(user32, "GetRawInputBuffer");
    }
    if (kernel32) {
        if (!g_origReadFile)
            g_origReadFile = (PFN_ReadFile)GetProcAddress(kernel32, "ReadFile");
        if (!g_origGetOverlappedResult)
            g_origGetOverlappedResult = (PFN_GetOverlappedResult)GetProcAddress(kernel32, "GetOverlappedResult");
        if (!g_origGetOverlappedResultEx)
            g_origGetOverlappedResultEx = (PFN_GetOverlappedResultEx)GetProcAddress(kernel32, "GetOverlappedResultEx");
        if (!g_origCloseHandle)
            g_origCloseHandle = (PFN_CloseHandle)GetProcAddress(kernel32, "CloseHandle");
    }
}

static void PsScanAndPatchLoadedModules() {
    HMODULE hExe = GetModuleHandleW(NULL);
    PsPatchModuleIat(hExe);

    HANDLE snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, GetCurrentProcessId());
    if (snap != INVALID_HANDLE_VALUE) {
        MODULEENTRY32W me = {};
        me.dwSize = sizeof(me);
        if (Module32FirstW(snap, &me)) {
            do {
                if (me.hModule == hExe) continue;
                if (PsIsWindowsSystemPath(me.szExePath)) continue;
                if (PsIsKnownInputDllName(me.szModule) || PsIsPathInDir(me.szExePath, g_dllDir)) {
                    PsPatchModuleIat(me.hModule);
                }
            } while (Module32NextW(snap, &me));
        }
        CloseHandle(snap);
    }

    // Fallback via GetProcAddress ONLY for originals not already captured from an existing IAT hook.
    PsEnsureOrigPointers();
}
