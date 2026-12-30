// test_ps_dinput.cpp — Deep test & micro-benchmark harness for:
//   1. Native PlayStation (DualSense, DualSense Edge, DualShock 4) Raw Input & HID support (wgi_proxy.cpp + ps_input.h)
//   2. Native DirectInput 8 proxy (dinput8_proxy.cpp)
//   3. Compiled DLL export & version-info ABI checks for both x64 and x86.

#define ADZ_TESTS
#define WIN32_LEAN_AND_MEAN
#define DIRECTINPUT_VERSION 0x0800
#include <windows.h>
#include <intrin.h>
#include <roapi.h>
#include <winstring.h>
#include <windows.gaming.input.h>
#include <dinput.h>
#include <tlhelp32.h>
#include <math.h>
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <cmath>
#include <limits>
#include <vector>

#pragma warning(push)
#pragma warning(disable: 4505)
namespace adz_wgi_test {
#include "wgi_proxy.cpp"
}

namespace adz_di8_test {
#include "dinput8_proxy.cpp"
}
#pragma warning(pop)

#define CHECK(expr) do { \
    if (!(expr)) { \
        std::fprintf(stderr, "FAILED line %d: %s\n", __LINE__, #expr); \
        std::exit(1); \
    } \
} while (0)

static double NowNs() {
    static LARGE_INTEGER freq = [] { LARGE_INTEGER f; QueryPerformanceFrequency(&f); return f; }();
    LARGE_INTEGER t;
    QueryPerformanceCounter(&t);
    return (double)t.QuadPart * 1e9 / (double)freq.QuadPart;
}

static bool CheckProductName(const wchar_t* path, const wchar_t* expected) {
    DWORD handle = 0;
    DWORD sz = GetFileVersionInfoSizeW(path, &handle);
    if (!sz) return false;
    std::vector<BYTE> buf(sz);
    if (!GetFileVersionInfoW(path, 0, sz, buf.data())) return false;
    void* val = nullptr;
    UINT len = 0;
    if (!VerQueryValueW(buf.data(), L"\\StringFileInfo\\040904B0\\ProductName", &val, &len)) return false;
    return len > 0 && wcscmp((LPCWSTR)val, expected) == 0;
}

// --- PlayStation HID / RawInput Tests ---

static BOOL WINAPI MockReadFilePending(HANDLE, LPVOID, DWORD, LPDWORD, LPOVERLAPPED) {
    SetLastError(ERROR_IO_PENDING);
    return FALSE;
}

static BOOL WINAPI MockGetOverlappedOk(HANDLE, LPOVERLAPPED, LPDWORD transferred, BOOL) {
    *transferred = 64;
    SetLastError(ERROR_SUCCESS);
    return TRUE;
}

static BOOL WINAPI MockGetOverlappedExOk(HANDLE, LPOVERLAPPED, LPDWORD transferred, DWORD, BOOL) {
    *transferred = 64;
    SetLastError(ERROR_SUCCESS);
    return TRUE;
}

static void TestPlayStation() {
    using namespace adz_wgi_test;

    // #7: Exact resting center 128 (0x80) at Buffer = 0% produces ZERO drift; endpoints preserved.
    AntiDeadzoneConfig zeroBufCfg = { 1, SHAPE_CIRCLE, 0.20f, 0.0f, 0.20f, 0.0f, 0 };
    uint8_t rest[64] = {};
    rest[0] = 0x01; rest[1] = 128; rest[2] = 128; rest[3] = 128; rest[4] = 128;
    CHECK(TransformPlayStationReport(PsKind::DualSense, rest, 64, zeroBufCfg, 0));
    CHECK(rest[1] == 128 && rest[2] == 128 && rest[3] == 128 && rest[4] == 128);
    rest[1] = 0; rest[2] = 128; rest[3] = 255; rest[4] = 128;
    CHECK(TransformPlayStationReport(PsKind::DualSense, rest, 64, zeroBufCfg, 0));
    CHECK(rest[1] == 0 && rest[2] == 128 && rest[3] == 255 && rest[4] == 128);

    CHECK(IdentifySonyPid(0x054C, 0x05C4) == PsKind::DualShock4);
    CHECK(IdentifySonyPid(0x054C, 0x09CC) == PsKind::DualShock4);
    CHECK(IdentifySonyPid(0x054C, 0x0BA0) == PsKind::DualShock4);
    CHECK(IdentifySonyPid(0x054C, 0x0CE6) == PsKind::DualSense);
    CHECK(IdentifySonyPid(0x054C, 0x0DF2) == PsKind::DualSense);
    CHECK(IdentifySonyPid(0x045E, 0x028E) == PsKind::None);
    CHECK(IdentifySonyPid(0x054C, 0x1234) == PsKind::None);

    AntiDeadzoneConfig cfg = { 1, SHAPE_CIRCLE, 0.20f, 0.02f, 0.0f, 0.0f, 0 };

    // 1. DS4 USB (0x01)
    uint8_t ds4usb[64] = {};
    ds4usb[0] = 0x01;
    ds4usb[1] = 192; // +0.506 -> ~+0.605 -> ~205
    ds4usb[2] = 128;
    ds4usb[3] = 200; // right stick antiDz=0 -> untouched
    ds4usb[4] = 90;
    ds4usb[5] = 0x20; // face button pressed
    ds4usb[8] = 255;  // L2 pressed
    CHECK(TransformPlayStationReport(PsKind::DualShock4, ds4usb, 64, cfg, 0));
    CHECK(std::abs((int)ds4usb[1] - 205) <= 1);
    CHECK(std::abs((int)ds4usb[2] - 128) <= 1);
    CHECK(ds4usb[3] == 200 && ds4usb[4] == 90);
    CHECK(ds4usb[5] == 0x20 && ds4usb[8] == 255);

    // 2. DS4 BT extended (0x11, 78B) with valid CRC-32
    uint8_t ds4bt[78] = {};
    ds4bt[0] = 0x11;
    ds4bt[3] = 192;
    ds4bt[4] = 128;
    ds4bt[7] = 0x42; // dpad + btn
    ds4bt[10] = 200;
    uint32_t crc = PsBtHidCrc32(ds4bt, 74);
    memcpy(ds4bt + 74, &crc, 4);
    CHECK(TransformPlayStationReport(PsKind::DualShock4, ds4bt, 78, cfg, 0));
    CHECK(std::abs((int)ds4bt[3] - 205) <= 1);
    uint32_t gotCrc = 0;
    memcpy(&gotCrc, ds4bt + 74, 4);
    CHECK(gotCrc == PsBtHidCrc32(ds4bt, 74));

    // Corrupted CRC must NOT be overwritten with a fake valid CRC
    uint8_t ds4bad[78] = {};
    ds4bad[0] = 0x11;
    ds4bad[3] = 192;
    ds4bad[4] = 128;
    uint32_t badCrc = 0xDEADBEEFu;
    memcpy(ds4bad + 74, &badCrc, 4);
    CHECK(TransformPlayStationReport(PsKind::DualShock4, ds4bad, 78, cfg, 0));
    memcpy(&gotCrc, ds4bad + 74, 4);
    CHECK(gotCrc == 0xDEADBEEFu);

    // 3. DualSense USB (0x01, 64B) + overlay block modes (0x02 & 0x01)
    uint8_t dsUsb[64] = {};
    dsUsb[0] = 0x01; dsUsb[1] = 192; dsUsb[2] = 128;
    dsUsb[5] = 220; dsUsb[6] = 180; // L2/R2
    dsUsb[8] = 0x42; dsUsb[9] = 0xFF; dsUsb[10] = 0x0F; // dpad+buttons
    CHECK(TransformPlayStationReport(PsKind::DualSense, dsUsb, 64, cfg, 0x02));
    CHECK(std::abs((int)dsUsb[1] - 205) <= 1); // sticks stay live
    CHECK(dsUsb[5] == 0 && dsUsb[6] == 0);     // triggers blocked
    CHECK(dsUsb[8] == 0x08 && dsUsb[9] == 0 && dsUsb[10] == 0); // dpad neutral, buttons blocked

    dsUsb[1] = 250; dsUsb[2] = 10; dsUsb[5] = 255; dsUsb[8] = 0xF1;
    CHECK(TransformPlayStationReport(PsKind::DualSense, dsUsb, 64, cfg, 0x01));
    CHECK(dsUsb[1] == 0x80 && dsUsb[2] == 0x80 && dsUsb[3] == 0x80 && dsUsb[4] == 0x80);
    CHECK(dsUsb[5] == 0 && dsUsb[6] == 0 && dsUsb[8] == 0x08 && dsUsb[9] == 0 && dsUsb[10] == 0);

    // 4. DualSense BT simple (0x01, 10B) and 78B padded BT simple report
    uint8_t dsBtSimple[10] = {};
    dsBtSimple[0] = 0x01; dsBtSimple[1] = 192; dsBtSimple[2] = 128;
    dsBtSimple[5] = 0x31; dsBtSimple[6] = 0x0F; dsBtSimple[8] = 200; dsBtSimple[9] = 150;
    CHECK(TransformPlayStationReport(PsKind::DualSense, dsBtSimple, 10, cfg, 0x02));
    CHECK(std::abs((int)dsBtSimple[1] - 205) <= 1);
    CHECK(dsBtSimple[5] == 0x08 && dsBtSimple[6] == 0 && dsBtSimple[8] == 0 && dsBtSimple[9] == 0);

    // Regression: DualSense BT simple 0x01 delivered in a 78-byte HID buffer must NOT use USB offsets
    uint8_t dsBtSimple78[78] = {};
    dsBtSimple78[0] = 0x01; dsBtSimple78[1] = 192; dsBtSimple78[2] = 128;
    dsBtSimple78[5] = 0x31; dsBtSimple78[6] = 0x0F; dsBtSimple78[8] = 200; dsBtSimple78[9] = 150;
    CHECK(TransformPlayStationReport(PsKind::DualSense, dsBtSimple78, 78, cfg, 0x02));
    CHECK(std::abs((int)dsBtSimple78[1] - 205) <= 1);
    CHECK(dsBtSimple78[5] == 0x08 && dsBtSimple78[6] == 0 && dsBtSimple78[8] == 0 && dsBtSimple78[9] == 0);

    // Regression: DS4 BT 0x11 in a 547-byte HID buffer (Windows InputReportByteLength=547)
    uint8_t ds4bt547[547] = {};
    ds4bt547[0] = 0x11; ds4bt547[3] = 192; ds4bt547[4] = 128;
    ds4bt547[7] = 0x42; ds4bt547[10] = 200;
    crc = PsBtHidCrc32(ds4bt547, 74);
    memcpy(ds4bt547 + 74, &crc, 4);
    CHECK(TransformPlayStationReport(PsKind::DualShock4, ds4bt547, sizeof(ds4bt547), cfg, 0));
    CHECK(std::abs((int)ds4bt547[3] - 205) <= 1);
    memcpy(&gotCrc, ds4bt547 + 74, 4);
    CHECK(gotCrc == PsBtHidCrc32(ds4bt547, 74));

    // 5. DualSense BT extended (0x31, 78B) + valid CRC-32 after blocking
    uint8_t dsBt[78] = {};
    dsBt[0] = 0x31; dsBt[2] = 192; dsBt[3] = 128;
    dsBt[6] = 200; dsBt[7] = 200; dsBt[9] = 0x21; dsBt[10] = 0x0F;
    crc = PsBtHidCrc32(dsBt, 74);
    memcpy(dsBt + 74, &crc, 4);
    CHECK(TransformPlayStationReport(PsKind::DualSense, dsBt, 78, cfg, 0x02));
    CHECK(std::abs((int)dsBt[2] - 205) <= 1);
    CHECK(dsBt[6] == 0 && dsBt[7] == 0 && dsBt[9] == 0x08 && dsBt[10] == 0);
    memcpy(&gotCrc, dsBt + 74, 4);
    CHECK(gotCrc == PsBtHidCrc32(dsBt, 74));

    // 6. CloseHandle cache eviction + lock-free bloom filter prevents handle-reuse corruption
    HANDLE fakeHid = (HANDLE)(uintptr_t)0xCAFE1234;
    HANDLE uncachedOther = (HANDLE)(uintptr_t)0x00001008;
    AcquireSRWLockExclusive(&g_psLock);
    g_psHidCache[0] = { fakeHid, PsKind::DualSense, true };
    InterlockedIncrement(&g_psHidValidCount);
    PsRebuildHandleBloomLocked();
    ReleaseSRWLockExclusive(&g_psLock);
    CHECK(((uint64_t)InterlockedCompareExchange64(&g_psHandleBloom, 0, 0) & PsHandleBit(fakeHid)) != 0);
    // Closing an uncached handle takes the bloom fast-path without evicting fakeHid
    PsEvictHidHandle(uncachedOther);
    CHECK(g_psHidCache[0].valid && g_psHidCache[0].file == fakeHid);
    PsEvictHidHandle(fakeHid);
    bool stillCached = false;
    AcquireSRWLockShared(&g_psLock);
    for (unsigned i = 0; i < g_psHidHighWater; ++i) {
        if (g_psHidCache[i].valid && g_psHidCache[i].file == fakeHid) stillCached = true;
    }
    ReleaseSRWLockShared(&g_psLock);
    CHECK(!stillCached);
    CHECK(g_psHidHighWater == 0);
    CHECK(InterlockedCompareExchange64(&g_psHandleBloom, 0, 0) == 0);

    // 7. Async ReadFile ERROR_IO_PENDING preservation + GetOverlappedResult + Ex single-transform
    g_cfg = cfg;
    g_iniLoadedOnce = 1;
    g_lastStatTick = (LONGLONG)GetTickCount64();
    EnsureBlockMapping();
    g_lastConfigGen = GetSharedConfigGen();
    g_origReadFile = MockReadFilePending;
    g_origGetOverlappedResult = MockGetOverlappedOk;
    g_origGetOverlappedResultEx = MockGetOverlappedExOk;
    // Seed fake handle in cache
    AcquireSRWLockExclusive(&g_psLock);
    g_psHidCache[1] = { fakeHid, PsKind::DualSense, true };
    InterlockedIncrement(&g_psHidValidCount);
    PsRebuildHandleBloomLocked();
    ReleaseSRWLockExclusive(&g_psLock);

    uint8_t asyncBuf[64] = {};
    asyncBuf[0] = 0x01; asyncBuf[1] = 192; asyncBuf[2] = 128;
    OVERLAPPED ov = {};
    DWORD readBytes = 0;
    BOOL rok = Hook_ReadFile(fakeHid, asyncBuf, 64, &readBytes, &ov);
    CHECK(!rok);
    CHECK(GetLastError() == ERROR_IO_PENDING);
    DWORD xfer = 0;
    CHECK(Hook_GetOverlappedResult(fakeHid, &ov, &xfer, FALSE));
    CHECK(std::abs((int)asyncBuf[1] - 205) <= 1);
    int afterFirst = asyncBuf[1];
    // Second completion call for same OVERLAPPED must NOT double-transform!
    CHECK(Hook_GetOverlappedResult(fakeHid, &ov, &xfer, FALSE));
    CHECK(asyncBuf[1] == afterFirst);

    // Same for GetOverlappedResultEx
    asyncBuf[1] = 192; asyncBuf[2] = 128;
    CHECK(!Hook_ReadFile(fakeHid, asyncBuf, 64, &readBytes, &ov));
    CHECK(GetLastError() == ERROR_IO_PENDING);
    CHECK(Hook_GetOverlappedResultEx(fakeHid, &ov, &xfer, 0, FALSE));
    CHECK(std::abs((int)asyncBuf[1] - 205) <= 1);
    PsEvictHidHandle(fakeHid);

    // 7b. Regression: Hook_ReadFile handles 547-byte DS4 Bluetooth reports (ceiling raised from 128 -> 1024)
    AcquireSRWLockExclusive(&g_psLock);
    g_psHidCache[1] = { fakeHid, PsKind::DualShock4, true };
    InterlockedIncrement(&g_psHidValidCount);
    PsRebuildHandleBloomLocked();
    ReleaseSRWLockExclusive(&g_psLock);
    g_origReadFile = [](HANDLE, LPVOID buf, DWORD n, LPDWORD got, LPOVERLAPPED) -> BOOL {
        CHECK(n == 547);
        uint8_t* b = (uint8_t*)buf;
        memset(b, 0, n);
        b[0] = 0x11; b[3] = 192; b[4] = 128;
        uint32_t c = PsBtHidCrc32(b, 74);
        memcpy(b + 74, &c, 4);
        if (got) *got = 547;
        SetLastError(ERROR_SUCCESS);
        return TRUE;
    };
    uint8_t bt547Buf[547] = {};
    DWORD got547 = 0;
    CHECK(Hook_ReadFile(fakeHid, bt547Buf, sizeof(bt547Buf), &got547, NULL));
    CHECK(got547 == 547);
    CHECK(std::abs((int)bt547Buf[3] - 205) <= 1);
    uint32_t crc547 = 0;
    memcpy(&crc547, bt547Buf + 74, 4);
    CHECK(crc547 == PsBtHidCrc32(bt547Buf, 74));
    PsEvictHidHandle(fakeHid);

    // #6: Synchronous overlapped ReadFile with lpNumberOfBytesRead == NULL uses ov.InternalHigh (10B), not buffer cap (128B).
    AcquireSRWLockExclusive(&g_psLock);
    g_psHidCache[1] = { fakeHid, PsKind::DualSense, true };
    InterlockedIncrement(&g_psHidValidCount);
    PsRebuildHandleBloomLocked();
    ReleaseSRWLockExclusive(&g_psLock);
    g_origReadFile = [](HANDLE, LPVOID buf, DWORD, LPDWORD, LPOVERLAPPED ovPtr) -> BOOL {
        uint8_t* b = (uint8_t*)buf;
        b[0] = 0x01; b[1] = 192; b[2] = 128; b[5] = 0x31; b[8] = 200; b[9] = 150;
        if (ovPtr) ovPtr->InternalHigh = 10;
        SetLastError(ERROR_SUCCESS);
        return TRUE;
    };
    uint8_t syncOvBuf[128] = {};
    OVERLAPPED syncOv = {};
    CHECK(Hook_ReadFile(fakeHid, syncOvBuf, 128, NULL, &syncOv));
    // With 10-byte BT simple layout, len=10 transforms sticks cleanly without touching USB-only byte 64+.
    CHECK(std::abs((int)syncOvBuf[1] - 205) <= 1);
    PsEvictHidHandle(fakeHid);

    // 8. Multi-block raw input buffer (mouse untouched + DualSense HID transformed)
    HANDLE fakeRawDev = (HANDLE)(uintptr_t)0xBEEF5678;
    AcquireSRWLockExclusive(&g_psLock);
    g_psRawCache[0] = { fakeRawDev, PsKind::DualSense, true };
    if (g_psRawHighWater < 1) g_psRawHighWater = 1;
    ReleaseSRWLockExclusive(&g_psLock);

    uint8_t rawBuf[256] = {};
    RAWINPUT* r0 = (RAWINPUT*)rawBuf;
    r0->header.dwType = RIM_TYPEMOUSE;
    r0->header.dwSize = (DWORD)sizeof(RAWINPUT);
    r0->data.mouse.lLastX = 77;
    r0->data.mouse.lLastY = -33;
    PsTransformRawInputBlock(r0, r0->header.dwSize);
    CHECK(r0->data.mouse.lLastX == 77 && r0->data.mouse.lLastY == -33);

    RAWINPUT* r1 = (RAWINPUT*)(rawBuf + 128);
    r1->header.dwType = RIM_TYPEHID;
    r1->header.hDevice = fakeRawDev;
    r1->header.dwSize = (DWORD)(offsetof(RAWINPUT, data.hid.bRawData) + 64);
    r1->data.hid.dwSizeHid = 64;
    r1->data.hid.dwCount = 1;
    r1->data.hid.bRawData[0] = 0x01;
    r1->data.hid.bRawData[1] = 192;
    r1->data.hid.bRawData[2] = 128;
    PsTransformRawInputBlock(r1, r1->header.dwSize);
    CHECK(std::abs((int)r1->data.hid.bRawData[1] - 205) <= 1);

    // 8b. Regression: Hook_GetRawInputBuffer 2-packet alignment (non-8-byte-multiple block 0 dwSize -> WOW64 8-byte stride on x86)
    {
        const size_t align = PsRawInputBufferAlign();
        const DWORD pktSz = (DWORD)(offsetof(RAWINPUT, data.hid.bRawData) + 12); // 4 mod 8 on both x64 (44) and x86 (36)
        const size_t stride = ((size_t)pktSz + align - 1) & ~(align - 1);
        CHECK((pktSz % 8) != 0);
#ifdef _WIN64
        CHECK(align == 8);
#else
        BOOL isWow = FALSE;
        CHECK(align == ((IsWow64Process(GetCurrentProcess(), &isWow) && isWow) ? 8u : 4u));
#endif
        static uint8_t s_ribBuf[256];
        static DWORD s_ribPktSz;
        static size_t s_ribStride;
        static HANDLE s_ribDev;
        memset(s_ribBuf, 0, sizeof(s_ribBuf));
        s_ribPktSz = pktSz;
        s_ribStride = stride;
        s_ribDev = fakeRawDev;
        auto fillPkt = [](RAWINPUT* p) {
            p->header.dwType = RIM_TYPEHID;
            p->header.hDevice = s_ribDev;
            p->header.dwSize = s_ribPktSz;
            p->data.hid.dwSizeHid = 12;
            p->data.hid.dwCount = 1;
            p->data.hid.bRawData[0] = 0x01;
            p->data.hid.bRawData[1] = 192;
            p->data.hid.bRawData[2] = 128;
        };
        g_origGetRawInputBuffer = [](PRAWINPUT out, PUINT pcb, UINT) -> UINT {
            uint8_t* dst = (uint8_t*)out;
            RAWINPUT* b0 = (RAWINPUT*)dst;
            RAWINPUT* b1 = (RAWINPUT*)(dst + s_ribStride);
            memset(dst, 0, s_ribStride + s_ribPktSz);
            b0->header.dwType = RIM_TYPEHID; b0->header.hDevice = s_ribDev; b0->header.dwSize = s_ribPktSz;
            b0->data.hid.dwSizeHid = 12; b0->data.hid.dwCount = 1;
            b0->data.hid.bRawData[0] = 0x01; b0->data.hid.bRawData[1] = 192; b0->data.hid.bRawData[2] = 128;
            b1->header.dwType = RIM_TYPEHID; b1->header.hDevice = s_ribDev; b1->header.dwSize = s_ribPktSz;
            b1->data.hid.dwSizeHid = 12; b1->data.hid.dwCount = 1;
            b1->data.hid.bRawData[0] = 0x01; b1->data.hid.bRawData[1] = 192; b1->data.hid.bRawData[2] = 128;
            *pcb = (UINT)(s_ribStride + s_ribPktSz);
            return 2;
        };
        (void)fillPkt;
        UINT cb = (UINT)sizeof(s_ribBuf);
        CHECK(Hook_GetRawInputBuffer((PRAWINPUT)s_ribBuf, &cb, sizeof(RAWINPUTHEADER)) == 2);
        RAWINPUT* out0 = (RAWINPUT*)s_ribBuf;
        RAWINPUT* out1 = (RAWINPUT*)(s_ribBuf + stride);
        CHECK(std::abs((int)out0->data.hid.bRawData[1] - 205) <= 1);
        CHECK(std::abs((int)out1->data.hid.bRawData[1] - 205) <= 1);
        g_origGetRawInputBuffer = NULL;
    }

    // 8c. Regression: delay-load IAT thunk pointing to an in-module stub must NOT overwrite g_origGetRawInputData
    {
        struct FakeDelayMod {
            uint8_t stub[16];
            char    nameBytes[sizeof(IMAGE_IMPORT_BY_NAME) + 32];
            IMAGE_THUNK_DATA orig[2];
            IMAGE_THUNK_DATA iat[2];
        } dm = {};
        IMAGE_IMPORT_BY_NAME* ibn = (IMAGE_IMPORT_BY_NAME*)dm.nameBytes;
        strcpy_s(ibn->Name, 32, "GetRawInputData");
        dm.orig[0].u1.AddressOfData = (decltype(dm.orig[0].u1.AddressOfData))offsetof(FakeDelayMod, nameBytes);
        dm.iat[0].u1.Function       = (decltype(dm.iat[0].u1.Function))(uintptr_t)&dm.stub[0];
        PFN_GetRawInputData savedPrev = g_origGetRawInputData;
        g_origGetRawInputData = NULL;
        CHECK(PsPatchThunkTable((uint8_t*)&dm, (DWORD)sizeof(dm), "user32.dll", dm.orig, dm.iat, true));
        CHECK((void*)(uintptr_t)dm.iat[0].u1.Function == (void*)&Hook_GetRawInputData);
        CHECK(g_origGetRawInputData != NULL);
        CHECK((uint8_t*)g_origGetRawInputData < (uint8_t*)&dm || (uint8_t*)g_origGetRawInputData >= (uint8_t*)&dm + sizeof(dm));
        g_origGetRawInputData = savedPrev;
    }

    // 9. Micro-benchmarks
    const int N = 200000;
    double t0 = NowNs();
    for (int i = 0; i < N; ++i) {
        ds4usb[1] = 192; ds4usb[2] = 128;
        TransformPlayStationReport(PsKind::DualShock4, ds4usb, 64, cfg, 0);
    }
    double tUsb = (NowNs() - t0) / N;

    t0 = NowNs();
    for (int i = 0; i < N; ++i) {
        dsBt[2] = 192; dsBt[3] = 128;
        TransformPlayStationReport(PsKind::DualSense, dsBt, 78, cfg, 0);
    }
    double tBt = (NowNs() - t0) / N;

    t0 = NowNs();
    for (int i = 0; i < N; ++i) {
        PsTransformRawInputBlock(r0, r0->header.dwSize);
    }
    double tMouse = (NowNs() - t0) / N;

    std::printf("[BENCH] PS USB report: %.1f ns/call | PS BT+CRC32 report: %.1f ns/call | RawInput mouse fast-path: %.1f ns/call\n",
                tUsb, tBt, tMouse);
    std::puts("[PASS] PlayStation DualSense / Edge / DualShock 4 tests");
}

// --- DirectInput 8 Mock COM Objects & Tests ---

struct FakeDiDevice {
    void** vtbl;
    ULONG refs;
    BYTE  devType;
    WORD  vid;
    LONG  minVal[6];
    LONG  maxVal[6];
    DIJOYSTATE2 state;
    LONG  getPropCalls;
};

static ULONG STDMETHODCALLTYPE Fake_Rel(void* p) {
    FakeDiDevice* d = (FakeDiDevice*)p;
    return (d->refs > 0) ? --d->refs : 0;
}
static HRESULT STDMETHODCALLTYPE Fake_GetProp(void* p, REFGUID prop, LPDIPROPHEADER hdr) {
    FakeDiDevice* d = (FakeDiDevice*)p;
    d->getPropCalls++;
    if (&prop == &DIPROP_VIDPID) {
        ((LPDIPROPDWORD)hdr)->dwData = d->vid;
        return S_OK;
    }
    if (&prop == &DIPROP_RANGE) {
        for (int i = 0; i < 6; ++i) {
            if (adz_di8_test::kDiAxisOffsets[i] == hdr->dwObj) {
                ((LPDIPROPRANGE)hdr)->lMin = d->minVal[i];
                ((LPDIPROPRANGE)hdr)->lMax = d->maxVal[i];
                return S_OK;
            }
        }
    }
    return E_FAIL;
}
static HRESULT STDMETHODCALLTYPE Fake_SetProp(void* p, REFGUID prop, LPCDIPROPHEADER hdr) {
    FakeDiDevice* d = (FakeDiDevice*)p;
    if (&prop == &DIPROP_RANGE) {
        const DIPROPRANGE* r = (const DIPROPRANGE*)hdr;
        if (hdr->dwHow == DIPH_DEVICE || hdr->dwHow == DIPH_BYID) {
            for (int i = 0; i < 6; ++i) { d->minVal[i] = r->lMin; d->maxVal[i] = r->lMax; }
            return S_OK;
        }
        for (int i = 0; i < 6; ++i) {
            if (adz_di8_test::kDiAxisOffsets[i] == hdr->dwObj) {
                d->minVal[i] = r->lMin;
                d->maxVal[i] = r->lMax;
                return S_OK;
            }
        }
    }
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE Fake_GetState(void* p, DWORD cbData, LPVOID lpvData) {
    FakeDiDevice* d = (FakeDiDevice*)p;
    memcpy(lpvData, &d->state, cbData);
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE Fake_GetDevInfo(void* p, LPDIDEVICEINSTANCEW info) {
    FakeDiDevice* d = (FakeDiDevice*)p;
    info->dwDevType = d->devType;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE Fake_Stub() { return E_NOTIMPL; }

static void* g_fakeDevVtbl[18] = {
    (void*)&Fake_Stub,       // 0 QueryInterface
    (void*)&Fake_Stub,       // 1 AddRef
    (void*)&Fake_Rel,        // 2 Release
    (void*)&Fake_Stub,       // 3 GetCapabilities
    (void*)&Fake_Stub,       // 4 EnumObjects
    (void*)&Fake_GetProp,    // 5 GetProperty
    (void*)&Fake_SetProp,    // 6 SetProperty
    (void*)&Fake_Stub,       // 7 Acquire
    (void*)&Fake_Stub,       // 8 Unacquire
    (void*)&Fake_GetState,   // 9 GetDeviceState
    (void*)&Fake_Stub,       // 10 GetDeviceData
    (void*)&Fake_Stub,       // 11 SetDataFormat
    (void*)&Fake_Stub,       // 12 SetEventNotification
    (void*)&Fake_Stub,       // 13 SetCooperativeLevel
    (void*)&Fake_Stub,       // 14 GetObjectInfo
    (void*)&Fake_GetDevInfo, // 15 GetDeviceInfo
    (void*)&Fake_Stub,       // 16 RunControlPanel
    (void*)&Fake_Stub,       // 17 Initialize
};

static FakeDiDevice InitFakeDev(BYTE devType, WORD vid, LONG minV, LONG maxV) {
    FakeDiDevice d = {};
    d.vtbl = g_fakeDevVtbl;
    d.refs = 1;
    d.devType = devType;
    d.vid = vid;
    for (int i = 0; i < 6; ++i) { d.minVal[i] = minV; d.maxVal[i] = maxV; }
    return d;
}

static void TestDInput8() {
    using namespace adz_di8_test;
    g_cfg = { 1, SHAPE_CIRCLE, 0.20f, 0.02f, 0.20f, 0.02f, 0 };
    g_iniLoadedOnce = 1;
    g_lastStatTick = (LONGLONG)GetTickCount64();
    EnsureBlockMapping();
    g_lastConfigGen = GetSharedConfigGen();

    // #11: Exact resting center 32768 ([0..65535]) and 0 ([-32768..32767]) at Buffer = 0% produce ZERO drift.
    AntiDeadzoneConfig zeroBufDi = { 1, SHAPE_CIRCLE, 0.20f, 0.0f, 0.20f, 0.0f, 0 };
    DiAxisRange unsignedR[6] = { {0,65535},{0,65535},{0,65535},{0,65535},{0,65535},{0,65535} };
    DIJOYSTATE restU = {};
    restU.lX = 32768; restU.lY = 32768; restU.lZ = 32768; restU.lRz = 32768;
    TransformDInputState(sizeof(restU), &restU, true, unsignedR, zeroBufDi, 0);
    CHECK(restU.lX == 32768 && restU.lY == 32768 && restU.lZ == 32768 && restU.lRz == 32768);
    DiAxisRange signedR[6] = { {-32768,32767},{-32768,32767},{-32768,32767},{-32768,32767},{-32768,32767},{-32768,32767} };
    DIJOYSTATE restS = {};
    TransformDInputState(sizeof(restS), &restS, false, signedR, zeroBufDi, 0);
    CHECK(restS.lX == 0 && restS.lY == 0 && restS.lRx == 0 && restS.lRy == 0);

    // 1. Sony DualSense/DS4 layout (lX/lY + lZ/lRz)
    FakeDiDevice sony = InitFakeDev(DI8DEVTYPE_GAMEPAD, 0x054C, 0, 65535);
    sony.state.lX = 49151; sony.state.lY = 32768;
    sony.state.lZ = 49151; sony.state.lRz = 32768;
    sony.state.lRx = 50000; sony.state.lRy = 50000; // triggers untouched
    AttachDInputDevice(&sony, true);

    DIJOYSTATE js = {};
    auto getFn = (PFN_DevGetDeviceState)sony.vtbl[9];
    auto setFn = (PFN_DevSetProperty)sony.vtbl[6];
    auto relFn = (PFN_DevRelease)sony.vtbl[2];

    CHECK(SUCCEEDED(getFn(&sony, sizeof(js), &js)));
    CHECK(std::abs(js.lX - 52428) <= 2);
    CHECK(std::abs(js.lZ - 52428) <= 2);
    CHECK(js.lRx == 50000 && js.lRy == 50000);

    // 2. Per-axis SetProperty(DIPROP_RANGE) cached with ZERO GetProperty calls per poll
    DIPROPRANGE rX = {}; rX.diph = { sizeof(rX), sizeof(DIPROPHEADER), DIJOFS_X, DIPH_BYOFFSET }; rX.lMin = -1000; rX.lMax = 1000;
    DIPROPRANGE rY = {}; rY.diph = { sizeof(rY), sizeof(DIPROPHEADER), DIJOFS_Y, DIPH_BYOFFSET }; rY.lMin = 0; rY.lMax = 4096;
    CHECK(SUCCEEDED(setFn(&sony, DIPROP_RANGE, &rX.diph)));
    CHECK(SUCCEEDED(setFn(&sony, DIPROP_RANGE, &rY.diph)));
    sony.state.lX = 500; sony.state.lY = 2048;
    LONG beforeProps = sony.getPropCalls;
    for (int i = 0; i < 1000; ++i) {
        CHECK(SUCCEEDED(getFn(&sony, sizeof(js), &js)));
    }
    CHECK(sony.getPropCalls == beforeProps); // ZERO GetProperty calls during polling!
    CHECK(std::abs(js.lX - 600) <= 2);
    CHECK(std::abs(js.lY - 2048) <= 2);

    // 3. Racing wheel & flight stick must NOT be tracked/transformed
    FakeDiDevice wheel = InitFakeDev(DI8DEVTYPE_DRIVING, 0x046D, 0, 65535);
    wheel.state.lX = 49151; wheel.state.lY = 32768;
    AttachDInputDevice(&wheel, true);
    CHECK(SUCCEEDED(getFn(&wheel, sizeof(js), &js)));
    CHECK(js.lX == 49151);

    FakeDiDevice hotas = InitFakeDev(DI8DEVTYPE_FLIGHT, 0x044F, 0, 65535);
    hotas.state.lX = 49151; hotas.state.lY = 32768;
    AttachDInputDevice(&hotas, true);
    CHECK(SUCCEEDED(getFn(&hotas, sizeof(js), &js)));
    CHECK(js.lX == 49151);

    // 4. Release() cleanup: create/use/release 80 devices (>64 slot table)
    CHECK(relFn(&sony) == 0);
    for (int i = 0; i < 80; ++i) {
        FakeDiDevice pad = InitFakeDev(DI8DEVTYPE_GAMEPAD, 0x045E, -32768, 32767);
        pad.state.lX = 16384; pad.state.lY = 0;
        pad.state.lRx = 16384; pad.state.lRy = 0;
        AttachDInputDevice(&pad, true);
        CHECK(SUCCEEDED(getFn(&pad, sizeof(js), &js)));
        CHECK(std::abs(js.lX - 19660) <= 2);
        CHECK(std::abs(js.lRx - 19660) <= 2);
        CHECK(relFn(&pad) == 0);
    }

    // 5. Micro-benchmark (cached-range Hook_DevGetDeviceState)
    FakeDiDevice xb = InitFakeDev(DI8DEVTYPE_GAMEPAD, 0x045E, -32768, 32767);
    xb.state.lX = 16384; xb.state.lRx = 16384;
    AttachDInputDevice(&xb, true);
    const int N = 200000;
    double t0 = NowNs();
    for (int i = 0; i < N; ++i) {
        getFn(&xb, sizeof(js), &js);
    }
    double tDi = (NowNs() - t0) / N;
    CHECK(relFn(&xb) == 0);

    // 6. #28: One-shot lazy GetProperty(DIPROP_RANGE) after SetDataFormat (zero per-frame calls afterward)
    FakeDiDevice lazy = InitFakeDev(DI8DEVTYPE_GAMEPAD, 0x045E, -1000, 1000);
    lazy.state.lX = 500; lazy.state.lY = 0; lazy.state.lRx = 500; lazy.state.lRy = 0;
    AttachDInputDevice(&lazy, true);
    LONG p0 = lazy.getPropCalls;
    CHECK(SUCCEEDED(getFn(&lazy, sizeof(js), &js)));
    CHECK(lazy.getPropCalls == p0 + 6); // 6 axes queried ONCE on first GetDeviceState
    CHECK(std::abs(js.lX - 600) <= 2);
    for (int i = 0; i < 1000; ++i) {
        CHECK(SUCCEEDED(getFn(&lazy, sizeof(js), &js)));
    }
    CHECK(lazy.getPropCalls == p0 + 6); // ZERO GetProperty calls during the next 1,000 polls!
    CHECK(relFn(&lazy) == 0);

    // 6b. Regression: SetProperty(DIPROP_RANGE) with DIPH_BYID invalidates cached range & triggers one-shot re-query
    FakeDiDevice byId = InitFakeDev(DI8DEVTYPE_GAMEPAD, 0x045E, 0, 65535);
    byId.state.lX = 49151; byId.state.lY = 32768; byId.state.lRx = 32768; byId.state.lRy = 32768;
    AttachDInputDevice(&byId, true);
    LONG b0 = byId.getPropCalls;
    CHECK(SUCCEEDED(getFn(&byId, sizeof(js), &js)));
    CHECK(byId.getPropCalls == b0 + 6);
    DIPROPRANGE rById = {};
    rById.diph = { sizeof(rById), sizeof(DIPROPHEADER), DIDFT_ABSAXIS, DIPH_BYID };
    rById.lMin = -1000; rById.lMax = 1000;
    CHECK(SUCCEEDED(setFn(&byId, DIPROP_RANGE, &rById.diph)));
    byId.state.lX = 500; byId.state.lY = 0; byId.state.lRx = 0; byId.state.lRy = 0;
    CHECK(SUCCEEDED(getFn(&byId, sizeof(js), &js)));
    CHECK(byId.getPropCalls == b0 + 12); // invalidated & re-queried once!
    CHECK(std::abs(js.lX - 600) <= 2);
    for (int i = 0; i < 100; ++i) {
        CHECK(SUCCEEDED(getFn(&byId, sizeof(js), &js)));
    }
    CHECK(byId.getPropCalls == b0 + 12); // cached again -> zero per-frame GetProperty calls
    CHECK(relFn(&byId) == 0);

    // 7. Overlay block modes on DIJOYSTATE2
    DiAxisRange stdRange[6] = { {0,65535},{0,65535},{0,65535},{0,65535},{0,65535},{0,65535} };
    DIJOYSTATE2 j2 = {};
    j2.lX = 60000; j2.lY = 32768; j2.lZ = 32768; j2.lRz = 32768; j2.lRx = 50000; j2.lRy = 40000; j2.rgdwPOV[0] = 9000; j2.rgbButtons[5] = 0x80; j2.rgbButtons[100] = 0x80;
    TransformDInputState(sizeof(j2), &j2, true, stdRange, g_cfg, 0x02);
    CHECK(j2.lX > 60000); // stick kept live
    CHECK(j2.lRx == 0 && j2.lRy == 0 && j2.rgdwPOV[0] == 0xFFFFFFFFu && j2.rgbButtons[5] == 0 && j2.rgbButtons[100] == 0);
    // Regression: Move Mode (0x01) on Sony must release L2/R2 triggers (lRx/lRy == minVal = 0, NOT 32768)
    j2.lRx = 50000; j2.lRy = 40000;
    TransformDInputState(sizeof(j2), &j2, true, stdRange, g_cfg, 0x01);
    CHECK(j2.lX == 32768 && j2.lY == 32768 && j2.lZ == 32768 && j2.lRz == 32768 && j2.lRx == 0 && j2.lRy == 0);
    // Non-Sony Move Mode (0x01) centers right stick (lRx/lRy == 32768)
    j2.lRx = 50000; j2.lRy = 40000;
    TransformDInputState(sizeof(j2), &j2, false, stdRange, g_cfg, 0x01);
    CHECK(j2.lRx == 32768 && j2.lRy == 32768);

    // 8. Regression: IClassFactory::CreateInstance hook (CoCreateInstance(CLSID_DirectInput8))
    {
        static HRESULT (STDMETHODCALLTYPE *s_fakeDiVtbl[4])() = { nullptr, nullptr, nullptr, []() -> HRESULT { return S_OK; } };
        struct FakeDiObj { void** vtbl; };
        static FakeDiObj s_fakeDi = { (void**)s_fakeDiVtbl };
        static HRESULT (STDMETHODCALLTYPE *s_origCfCreate)(void*, LPUNKNOWN, REFIID, LPVOID*) =
            [](void*, LPUNKNOWN, REFIID, LPVOID* out) -> HRESULT {
                *out = &s_fakeDi;
                return S_OK;
            };
        static void* s_fakeCfVtbl[4] = {
            nullptr, nullptr, nullptr, (void*)s_origCfCreate
        };
        struct FakeCfObj { void** vtbl; } cf = { s_fakeCfVtbl };
        AttachClassFactory(&cf);
        void* gotDi = nullptr;
        auto cfCreate = (PFN_CfCreateInstance)cf.vtbl[3];
        CHECK(SUCCEEDED(cfCreate(&cf, NULL, IID_IDirectInput8W, &gotDi)));
        CHECK(gotDi == &s_fakeDi);
        CHECK(s_fakeDi.vtbl[3] == (void*)&Hook_DiCreateDevice);
    }

    std::printf("[BENCH] DInput8 Hook_DevGetDeviceState (cached range): %.1f ns/call\n", tDi);
    std::puts("[PASS] DirectInput 8 tests");
}

static void TestBuiltDllExports() {
#ifdef _WIN64
    const wchar_t* wgiPath  = L"..\\..\\dlls\\AntiDeadzone.WGI.x64.dll";
    const wchar_t* di8Path  = L"..\\..\\dlls\\AntiDeadzone.DInput8.x64.dll";
    const wchar_t* x910Path = L"..\\..\\dlls\\AntiDeadzone.XInput910.x64.dll";
    const wchar_t* xiPath   = L"..\\..\\dlls\\AntiDeadzone.x64.dll";
#else
    const wchar_t* wgiPath  = L"..\\..\\dlls\\AntiDeadzone.WGI.x86.dll";
    const wchar_t* di8Path  = L"..\\..\\dlls\\AntiDeadzone.DInput8.x86.dll";
    const wchar_t* x910Path = L"..\\..\\dlls\\AntiDeadzone.XInput910.x86.dll";
    const wchar_t* xiPath   = L"..\\..\\dlls\\AntiDeadzone.x86.dll";
#endif
    CHECK(CheckProductName(wgiPath, L"AntiDeadzone"));
    CHECK(CheckProductName(di8Path, L"AntiDeadzone"));
    CHECK(CheckProductName(x910Path, L"AntiDeadzone"));
    CHECK(CheckProductName(xiPath, L"AntiDeadzone"));

    HMODULE hXi = LoadLibraryW(xiPath);
    CHECK(hXi != nullptr);
    CHECK(GetProcAddress(hXi, "XInputGetDSoundAudioDeviceGuids") != nullptr);

    HMODULE hWgi = LoadLibraryW(wgiPath);
    CHECK(hWgi != nullptr);
    CHECK(GetProcAddress(hWgi, "GetFileVersionInfoW") != nullptr);
    CHECK(GetProcAddress(hWgi, "VerQueryValueW") != nullptr);

    HMODULE hDi8 = LoadLibraryW(di8Path);
    CHECK(hDi8 != nullptr);
    CHECK(GetProcAddress(hDi8, "DirectInput8Create") != nullptr);
    CHECK(GetProcAddress(hDi8, "GetdfDIJoystick") != nullptr);

    // Verify exact Windows xinput9_1_0.dll export ordinals (@2=Caps, @3=DSoundGuids, @4=GetState, @5=SetState).
    HMODULE h910 = LoadLibraryW(x910Path);
    CHECK(h910 != nullptr);
    CHECK(GetProcAddress(h910, MAKEINTRESOURCEA(2)) == GetProcAddress(h910, "XInputGetCapabilities"));
    CHECK(GetProcAddress(h910, MAKEINTRESOURCEA(3)) == GetProcAddress(h910, "XInputGetDSoundAudioDeviceGuids"));
    CHECK(GetProcAddress(h910, MAKEINTRESOURCEA(4)) == GetProcAddress(h910, "XInputGetState"));
    CHECK(GetProcAddress(h910, MAKEINTRESOURCEA(5)) == GetProcAddress(h910, "XInputSetState"));

    std::puts("[PASS] Built DLL exports, XInput910 ordinals & ProductName verified");
}

static LONG FloatBits(float v) {
    LONG b = 0;
    std::memcpy(&b, &v, sizeof(b));
    return b;
}

static void TestLivePreviewAndConcurrency() {
    volatile LONG fakeShm[16] = {};
    const uint32_t kHash = 0x12345678u;

    auto writeLive = [&](volatile LONG* shm, LONG evenSeq, uint32_t hash, LONG en, LONG shape,
                         float lAd, float lBuf, float rAd, float rBuf) {
        shm[2] = evenSeq - 1;
        MemoryBarrier();
        shm[3] = (LONG)hash;
        shm[4] = en;
        shm[5] = shape;
        shm[6] = FloatBits(lAd);
        shm[7] = FloatBits(lBuf);
        shm[8] = FloatBits(rAd);
        shm[9] = FloatBits(rBuf);
        MemoryBarrier();
        shm[2] = evenSeq;
    };

    // --- 1. WGI + PlayStation live preview ---
    {
        using namespace adz_wgi_test;
        volatile LONG* prevPtr = g_pBlockFlag;
        LONG prevHasGen = g_hasConfigGen;
        LONG prevHasLive = g_hasLiveCfg;
        uint32_t prevHash = g_cachedDirHash;
        LONG prevLoaded = g_iniLoadedOnce;
        AntiDeadzoneConfig prevCfg = g_cfg;

        std::memset((void*)fakeShm, 0, sizeof(fakeShm));
        g_pBlockFlag = fakeShm;
        g_hasConfigGen = 1;
        g_hasLiveCfg = 1;
        g_cachedDirHash = kHash;
        g_iniLoadedOnce = 1;
        g_lastConfigGen = fakeShm[1];
        g_cfg = { 1, SHAPE_CIRCLE, 0.20f, 0.0f, 0.20f, 0.0f, 0 };

        // Matching hash + 50% AD -> PsProcessReport applies 50% immediately
        writeLive(fakeShm, 2, kHash, 1, SHAPE_CIRCLE, 50.0f, 0.0f, 0.0f, 0.0f);
        AntiDeadzoneConfig eff = GetEffectiveConfig();
        CHECK(eff.enabled == 1 && std::fabs(eff.leftAntiDz - 0.50f) < 0.0001f);
        uint8_t ds5[64] = {};
        ds5[0] = 0x01;
        ds5[1] = 192; // ~ +0.50
        ds5[2] = 128; ds5[3] = 128; ds5[4] = 128;
        CHECK(PsProcessReport(PsKind::DualSense, ds5, 64));
        CHECK(std::abs((int)ds5[1] - 224) <= 2); // 0.50 + 0.50*0.50 = 0.75 -> ~224

        // Wrong hash -> stays at 20%
        writeLive(fakeShm, 4, kHash ^ 1u, 1, SHAPE_CIRCLE, 50.0f, 0.0f, 0.0f, 0.0f);
        eff = GetEffectiveConfig();
        CHECK(std::fabs(eff.leftAntiDz - 0.20f) < 0.0001f);

        // Odd seq -> ignored
        fakeShm[2] = 5;
        fakeShm[3] = (LONG)kHash;
        fakeShm[6] = FloatBits(80.0f);
        eff = GetEffectiveConfig();
        CHECK(std::fabs(eff.leftAntiDz - 0.20f) < 0.0001f);

        // enabled = 0 via live preview
        writeLive(fakeShm, 6, kHash, 0, SHAPE_CIRCLE, 50.0f, 0.0f, 0.0f, 0.0f);
        eff = GetEffectiveConfig();
        CHECK(eff.enabled == 0);

        // Shape switch to SHAPE_SQUARE
        writeLive(fakeShm, 8, kHash, 1, SHAPE_SQUARE, 35.0f, 5.0f, 25.0f, 2.0f);
        eff = GetEffectiveConfig();
        CHECK(eff.enabled == 1 && eff.shape == SHAPE_SQUARE);
        CHECK(std::fabs(eff.leftAntiDz - 0.35f) < 0.0001f && std::fabs(eff.leftBuffer - 0.05f) < 0.0001f);

        // NaN / Inf / out-of-range sanitization & clamping
        float nanV = std::numeric_limits<float>::quiet_NaN();
        float infV = std::numeric_limits<float>::infinity();
        writeLive(fakeShm, 10, kHash, 1, 99, nanV, infV, 250.0f, -10.0f);
        eff = GetEffectiveConfig();
        CHECK(eff.shape == SHAPE_CIRCLE);
        CHECK(eff.leftAntiDz == 0.0f && eff.leftBuffer == 0.0f);
        CHECK(std::fabs(eff.rightAntiDz - 1.0f) < 0.0001f && eff.rightBuffer == 0.0f);

        // Clear (dir_hash = 0) -> reverts to base g_cfg (20%)
        writeLive(fakeShm, 12, 0, 0, SHAPE_CIRCLE, 0.0f, 0.0f, 0.0f, 0.0f);
        eff = GetEffectiveConfig();
        CHECK(eff.enabled == 1 && eff.shape == SHAPE_CIRCLE && std::fabs(eff.leftAntiDz - 0.20f) < 0.0001f);

        // IGamepad 16-bit unsigned HID center-quantization snap (zero ghost drift at 95% AD & 0% buffer!)
        g_cfg = { 1, SHAPE_CIRCLE, 0.95f, 0.0f, 0.20f, 0.0f, 0 };
        auto stubOrig = [](IGamepad*, GamepadReading* out) -> HRESULT {
            out->Timestamp = 1;
            out->Buttons = GamepadButtons_None;
            out->LeftTrigger = 0.0;
            out->RightTrigger = 0.0;
            out->LeftThumbstickX = 0.000015259;
            out->LeftThumbstickY = -0.000015259;
            out->RightThumbstickX = 0.5;
            out->RightThumbstickY = 0.0;
            return S_OK;
        };
        GamepadReading r = {};
        CHECK(SUCCEEDED(ProcessGamepadReading(nullptr, &r, stubOrig)));
        CHECK(r.LeftThumbstickX == 0.0 && r.LeftThumbstickY == 0.0);
        CHECK(std::fabs(r.RightThumbstickX - 0.60) < 0.001);

        g_pBlockFlag = prevPtr;
        g_hasConfigGen = prevHasGen;
        g_hasLiveCfg = prevHasLive;
        g_cachedDirHash = prevHash;
        g_iniLoadedOnce = prevLoaded;
        g_cfg = prevCfg;
    }

    // --- 2. DirectInput 8 live preview ---
    {
        using namespace adz_di8_test;
        volatile LONG* prevPtr = g_pBlockFlag;
        LONG prevHasGen = g_hasConfigGen;
        LONG prevHasLive = g_hasLiveCfg;
        uint32_t prevHash = g_cachedDirHash;
        LONG prevLoaded = g_iniLoadedOnce;
        AntiDeadzoneConfig prevCfg = g_cfg;

        std::memset((void*)fakeShm, 0, sizeof(fakeShm));
        g_pBlockFlag = fakeShm;
        g_hasConfigGen = 1;
        g_hasLiveCfg = 1;
        g_cachedDirHash = kHash;
        g_iniLoadedOnce = 1;
        g_lastConfigGen = fakeShm[1];
        g_cfg = { 1, SHAPE_CIRCLE, 0.20f, 0.0f, 0.20f, 0.0f, 0 };

        FakeDiDevice xb = InitFakeDev(DI8DEVTYPE_GAMEPAD, 0x045E, -32768, 32767);
        xb.state.lX = 16384; xb.state.lY = 0;
        AttachDInputDevice(&xb, true);
        auto getFn = (PFN_DevGetDeviceState)xb.vtbl[9];
        auto relFn = (PFN_DevRelease)xb.vtbl[2];
        DIJOYSTATE js = {};

        // Matching hash + 50% AD -> Hook_DevGetDeviceState outputs ~24575
        writeLive(fakeShm, 2, kHash, 1, SHAPE_CIRCLE, 50.0f, 0.0f, 0.0f, 0.0f);
        CHECK(SUCCEEDED(getFn(&xb, sizeof(js), &js)));
        CHECK(std::abs(js.lX - 24575) <= 4);

        // Wrong hash -> stays at 20% (~19660)
        writeLive(fakeShm, 4, kHash ^ 0xFFu, 1, SHAPE_CIRCLE, 50.0f, 0.0f, 0.0f, 0.0f);
        CHECK(SUCCEEDED(getFn(&xb, sizeof(js), &js)));
        CHECK(std::abs(js.lX - 19660) <= 4);

        // Odd seq -> ignored (stays at 20%)
        fakeShm[2] = 5;
        fakeShm[3] = (LONG)kHash;
        fakeShm[6] = FloatBits(60.0f);
        CHECK(SUCCEEDED(getFn(&xb, sizeof(js), &js)));
        CHECK(std::abs(js.lX - 19660) <= 4);

        // enabled = 0 -> raw 16384
        writeLive(fakeShm, 6, kHash, 0, SHAPE_CIRCLE, 50.0f, 0.0f, 0.0f, 0.0f);
        CHECK(SUCCEEDED(getFn(&xb, sizeof(js), &js)));
        CHECK(js.lX == 16384);

        // Clear -> reverts to 20% (~19660)
        writeLive(fakeShm, 8, 0, 0, SHAPE_CIRCLE, 0.0f, 0.0f, 0.0f, 0.0f);
        CHECK(SUCCEEDED(getFn(&xb, sizeof(js), &js)));
        CHECK(std::abs(js.lX - 19660) <= 4);

        CHECK(relFn(&xb) == 0);
        g_pBlockFlag = prevPtr;
        g_hasConfigGen = prevHasGen;
        g_hasLiveCfg = prevHasLive;
        g_cachedDirHash = prevHash;
        g_iniLoadedOnce = prevLoaded;
        g_cfg = prevCfg;
    }

    // --- 3. Multi-threaded seqlock stress test (1 writer, 2 readers, 50,000 updates) ---
    {
        using namespace adz_wgi_test;
        volatile LONG* prevPtr = g_pBlockFlag;
        LONG prevHasGen = g_hasConfigGen;
        LONG prevHasLive = g_hasLiveCfg;
        uint32_t prevHash = g_cachedDirHash;
        AntiDeadzoneConfig prevCfg = g_cfg;

        std::memset((void*)fakeShm, 0, sizeof(fakeShm));
        g_pBlockFlag = fakeShm;
        g_hasConfigGen = 1;
        g_hasLiveCfg = 1;
        g_cachedDirHash = kHash;
        // Base config matches state A so falling back on odd seq is always pure state A.
        g_cfg = { 1, SHAPE_CIRCLE, 0.20f, 0.0f, 0.20f, 0.0f, 0 };

        struct StressCtx {
            volatile LONG* shm;
            volatile LONG done;
            volatile LONG tornCount;
            volatile LONG reads;
        } ctx = { fakeShm, 0, 0, 0 };

        auto readerProc = [](LPVOID param) -> DWORD {
            StressCtx* c = (StressCtx*)param;
            while (InterlockedCompareExchange(&c->done, 0, 0) == 0) {
                AntiDeadzoneConfig cfg = GetEffectiveConfig();
                bool isA = (cfg.shape == SHAPE_CIRCLE &&
                            std::fabs(cfg.leftAntiDz - 0.20f) < 0.0005f &&
                            std::fabs(cfg.rightAntiDz - 0.20f) < 0.0005f);
                bool isB = (cfg.shape == SHAPE_SQUARE &&
                            std::fabs(cfg.leftAntiDz - 0.60f) < 0.0005f &&
                            std::fabs(cfg.rightAntiDz - 0.60f) < 0.0005f);
                if (!isA && !isB) {
                    InterlockedIncrement(&c->tornCount);
                }
                InterlockedIncrement(&c->reads);
            }
            return 0;
        };

        HANDLE r1 = CreateThread(NULL, 0, readerProc, &ctx, 0, NULL);
        HANDLE r2 = CreateThread(NULL, 0, readerProc, &ctx, 0, NULL);
        CHECK(r1 && r2);

        for (int i = 1; i <= 50000; ++i) {
            bool b = (i & 1) != 0;
            LONG seq = i * 2;
            writeLive(fakeShm, seq, kHash, 1,
                      b ? SHAPE_SQUARE : SHAPE_CIRCLE,
                      b ? 60.0f : 20.0f, 0.0f,
                      b ? 60.0f : 20.0f, 0.0f);
        }
        InterlockedExchange(&ctx.done, 1);
        WaitForSingleObject(r1, INFINITE);
        WaitForSingleObject(r2, INFINITE);
        CloseHandle(r1);
        CloseHandle(r2);

        std::printf("[STRESS] Seqlock: 50,000 writes, %ld concurrent reads, %ld torn\n",
                    ctx.reads, ctx.tornCount);
        CHECK(ctx.reads > 0);
        CHECK(ctx.tornCount == 0);

        // --- 4. Idle fast-path micro-benchmark (1,000,000 calls) ---
        std::memset((void*)fakeShm, 0, sizeof(fakeShm));
        AntiDeadzoneConfig dummy = g_cfg;
        volatile int sink = 0;
        const int BENCH_N = 1000000;
        double t0 = NowNs();
        for (int i = 0; i < BENCH_N; ++i) {
            if (ReadLivePreviewConfig(&dummy, 1.0f)) sink++;
        }
        double nsPerCall = (NowNs() - t0) / BENCH_N;
        CHECK(sink == 0);
        std::printf("[BENCH] ReadLivePreviewConfig idle fast-path (seq==0): %.2f ns/call\n", nsPerCall);

        // --- 5. Lock-free g_cfg seqlock stress test (1 writer, 2 readers, 50,000 updates) ---
        {
            g_cfgSeq = 0;
            g_cfg = { 1, SHAPE_CIRCLE, 0.15f, 0.0f, 0.15f, 0.0f, 0 };
            struct CfgStress {
                volatile LONG done;
                volatile LONG torn;
                volatile LONG reads;
            } cctx = { 0, 0, 0 };
            auto cfgReader = [](LPVOID p) -> DWORD {
                CfgStress* c = (CfgStress*)p;
                while (ReadAtomic32(&c->done) == 0) {
                    AntiDeadzoneConfig cfg = ReadIniConfigSnapshot();
                    bool isA = (cfg.shape == SHAPE_CIRCLE && std::fabs(cfg.leftAntiDz - 0.15f) < 0.0005f && std::fabs(cfg.rightAntiDz - 0.15f) < 0.0005f);
                    bool isB = (cfg.shape == SHAPE_SQUARE && std::fabs(cfg.leftAntiDz - 0.45f) < 0.0005f && std::fabs(cfg.rightAntiDz - 0.45f) < 0.0005f);
                    if (!isA && !isB) InterlockedIncrement(&c->torn);
                    InterlockedIncrement(&c->reads);
                }
                return 0;
            };
            HANDLE cr1 = CreateThread(NULL, 0, cfgReader, &cctx, 0, NULL);
            HANDLE cr2 = CreateThread(NULL, 0, cfgReader, &cctx, 0, NULL);
            CHECK(cr1 && cr2);
            for (int i = 1; i <= 50000; ++i) {
                bool b = (i & 1) != 0;
                AcquireSRWLockExclusive(&g_cfgLock);
                InterlockedIncrement(&g_cfgSeq);
                g_cfg.shape = b ? SHAPE_SQUARE : SHAPE_CIRCLE;
                g_cfg.leftAntiDz = b ? 0.45f : 0.15f;
                g_cfg.rightAntiDz = b ? 0.45f : 0.15f;
                InterlockedIncrement(&g_cfgSeq);
                ReleaseSRWLockExclusive(&g_cfgLock);
            }
            InterlockedExchange(&cctx.done, 1);
            WaitForSingleObject(cr1, INFINITE);
            WaitForSingleObject(cr2, INFINITE);
            CloseHandle(cr1);
            CloseHandle(cr2);
            std::printf("[STRESS] g_cfg seqlock: 50,000 writes, %ld concurrent reads, %ld torn\n",
                        cctx.reads, cctx.torn);
            CHECK(cctx.reads > 0 && cctx.torn == 0);
        }

        // --- 6. CloseHandle non-HID bloom fast-path benchmark ---
        {
            HANDLE fakeHandle = (HANDLE)(uintptr_t)0x12345678;
            double tc0 = NowNs();
            for (int i = 0; i < BENCH_N; ++i) {
                PsEvictHidHandle(fakeHandle);
            }
            double nsClose = (NowNs() - tc0) / BENCH_N;
            std::printf("[BENCH] PsEvictHidHandle non-HID fast-path: %.2f ns/call\n", nsClose);
        }

        g_pBlockFlag = prevPtr;
        g_hasConfigGen = prevHasGen;
        g_hasLiveCfg = prevHasLive;
        g_cachedDirHash = prevHash;
        g_cfg = prevCfg;
    }

    std::puts("[PASS] Live shared-memory preview & seqlock stress tests");
}

int main() {
    TestPlayStation();
    TestDInput8();
    TestLivePreviewAndConcurrency();
    TestBuiltDllExports();
    std::puts("=== ALL PS HID & DINPUT8 TESTS PASSED ===");
    return 0;
}
