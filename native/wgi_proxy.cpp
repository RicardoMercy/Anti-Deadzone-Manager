// AntiDeadzone.WGI.dll — Zero-overhead per-game version.dll proxy that hooks
// Windows.Gaming.Input (IGamepad + IRawGameController) for Unity & WinRT games
// that bypass XInput (e.g., Silver Pines, Fall Guys, Risk of Rain 2, Valheim).
//
// Shares the exact same Steam Input anti-deadzone math, antideadzone.ini hot-reload,
// and Local\AntiDeadzone_BlockInput bitmask as AntiDeadzone.dll (XInput proxy):
//   0x01 = block ALL input including sticks (Move Mode)
//   0x02 = block ALL buttons & triggers; keep ONLY Left & Right analog sticks live (overlay open)
//
// Zero D3D/GPU hooks, zero polling threads: uses LdrRegisterDllNotification to
// wake a one-shot init thread only after Windows.Gaming.Input.dll loads.

#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <intrin.h>
#include <roapi.h>
#include <winstring.h>
#include <windows.gaming.input.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <wchar.h>

using namespace ABI::Windows::Foundation;
using namespace ABI::Windows::Foundation::Collections;
using namespace ABI::Windows::Gaming::Input;

// --- Shared Anti-Deadzone Config & Math ---

enum RhiDeadzoneShape {
    SHAPE_CROSS  = 0,
    SHAPE_CIRCLE = 1,
    SHAPE_SQUARE = 2,
};

struct AntiDeadzoneConfig {
    int   enabled;
    int   shape;
    float leftAntiDz;   // normalized 0..1
    float leftBuffer;   // normalized 0..1
    float rightAntiDz;  // normalized 0..1
    float rightBuffer;  // normalized 0..1
    int   logEnabled;
};

static wchar_t g_dllDir[MAX_PATH]  = {};
static wchar_t g_iniPath[MAX_PATH] = {};
static wchar_t g_logPath[MAX_PATH] = {};

static SRWLOCK            g_cfgLock       = SRWLOCK_INIT;
static AntiDeadzoneConfig g_cfg           = { 1, SHAPE_CIRCLE, 0.0f, 0.0f, 0.0f, 0.0f, 0 };
static volatile LONG      g_cfgSeq        = 0;
static volatile LONG64    g_lastStatTick  = 0;
static FILETIME           g_lastWriteTime = {};
static DWORD              g_lastFileSize  = 0xFFFFFFFF;
static volatile LONG      g_iniLoadedOnce = 0;
static FILETIME           g_lastProfilesDirTime = {};
static BOOL               g_hasProfilesDirTime  = FALSE;
static volatile LONG      g_lastConfigGen       = -1;

static SRWLOCK            g_blockLock        = SRWLOCK_INIT;
static HANDLE             g_hBlockMap        = NULL;
static volatile LONG*     g_pBlockFlag       = NULL;
static volatile LONG      g_hasConfigGen     = 0;
static volatile LONG      g_hasLiveCfg       = 0;
static volatile LONG64    g_lastBlockTryTick = 0;
static volatile LONG      g_blockRetryMs     = 500;
static volatile LONG      g_selfPinned       = 0;
static volatile LONG      g_wgiThreadDone    = 0;
static volatile LONG      g_loggedGpHit      = 0;
static volatile LONG      g_loggedRawHit     = 0;

static void PinSelfOnce() {
    if (InterlockedCompareExchange(&g_selfPinned, 1, 0) == 0) {
        HMODULE hPin = NULL;
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_PIN | GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
            (LPCWSTR)&PinSelfOnce,
            &hPin);
    }
}

static void WriteLog(const wchar_t* msg) {
    if (!g_logPath[0]) return;
    HANDLE h = CreateFileW(g_logPath, FILE_APPEND_DATA, FILE_SHARE_READ | FILE_SHARE_WRITE,
                           NULL, OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    if (h == INVALID_HANDLE_VALUE) return;
    DWORD written = 0;
    char buf[512];
    int n = WideCharToMultiByte(CP_UTF8, 0, msg, -1, buf, sizeof(buf) - 3, NULL, NULL);
    if (n > 1) {
        buf[n - 1] = '\r';
        buf[n]     = '\n';
        WriteFile(h, buf, (DWORD)(n + 1), &written, NULL);
    }
    CloseHandle(h);
}

static inline LONG ReadAtomic32(volatile LONG* p) { return *p; }
static inline LONG64 ReadAtomic64(volatile LONG64* p) {
#if defined(_WIN64)
    return *p;
#else
    return InterlockedCompareExchange64(p, 0, 0);
#endif
}

static void EnsureBlockMapping() {
    if (*(volatile LONG* const*)&g_pBlockFlag != NULL) return;
    LONGLONG now = (LONGLONG)GetTickCount64();
    if (now - ReadAtomic64(&g_lastBlockTryTick) < ReadAtomic32(&g_blockRetryMs)) return;

    AcquireSRWLockExclusive(&g_blockLock);
    if (!g_pBlockFlag) {
        now = (LONGLONG)GetTickCount64();
        LONG retryMs = ReadAtomic32(&g_blockRetryMs);
        if (now - ReadAtomic64(&g_lastBlockTryTick) >= retryMs) {
            InterlockedExchange64(&g_lastBlockTryTick, now);
            HANDLE h = OpenFileMappingW(FILE_MAP_READ, FALSE, L"Local\\AntiDeadzone_BlockInput");
            if (h) {
                void* view = MapViewOfFile(h, FILE_MAP_READ, 0, 0, 0);
                if (view) {
                    MEMORY_BASIC_INFORMATION mbi = {};
                    LONG hasGen = (VirtualQuery(view, &mbi, sizeof(mbi)) && mbi.RegionSize >= sizeof(LONG) * 2) ? 1 : 0;
                    LONG hasLive = (hasGen && mbi.RegionSize >= sizeof(LONG) * 10) ? 1 : 0;
                    g_hBlockMap = h;
                    InterlockedExchange(&g_hasConfigGen, hasGen);
                    InterlockedExchange(&g_hasLiveCfg, hasLive);
                    InterlockedExchange(&g_blockRetryMs, 500);
                    InterlockedExchangePointer((PVOID*)&g_pBlockFlag, view);
                } else {
                    CloseHandle(h);
                    LONG next = (retryMs < 2000) ? 2000 : 5000;
                    InterlockedExchange(&g_blockRetryMs, next);
                }
            } else {
                LONG next = (retryMs < 2000) ? 2000 : 5000;
                InterlockedExchange(&g_blockRetryMs, next);
            }
        }
    }
    ReleaseSRWLockExclusive(&g_blockLock);
}

static LONG GetOverlayBlockMask() {
    EnsureBlockMapping();
    volatile LONG* p = *(volatile LONG* const*)&g_pBlockFlag;
    return p ? p[0] : 0;
}

static LONG GetSharedConfigGen() {
    volatile LONG* p = *(volatile LONG* const*)&g_pBlockFlag;
    if (!p || g_hasConfigGen == 0) return -1;
    return p[1];
}

static double ClampD(double v, double lo, double hi) {
    if (v < lo) return lo;
    if (v > hi) return hi;
    return v;
}

static float ClampF(float v, float lo, float hi) {
    if (v < lo) return lo;
    if (v > hi) return hi;
    return v;
}

static double ParseAsciiDecimal(const wchar_t* s, bool* ok) {
    if (ok) *ok = false;
    if (!s) return 0.0;
    while (*s == L' ' || *s == L'\t') ++s;
    bool neg = false;
    if (*s == L'-') { neg = true; ++s; }
    else if (*s == L'+') { ++s; }
    double val = 0.0;
    bool any = false;
    while (*s >= L'0' && *s <= L'9') {
        val = val * 10.0 + (double)(*s - L'0');
        any = true;
        ++s;
    }
    if (*s == L'.' || *s == L',') {
        ++s;
        double scale = 0.1;
        while (*s >= L'0' && *s <= L'9') {
            val += (double)(*s - L'0') * scale;
            scale *= 0.1;
            any = true;
            ++s;
        }
    }
    if (!any) return 0.0;
    if (ok) *ok = true;
    return neg ? -val : val;
}

static float ReadIniPercent(const wchar_t* key, const wchar_t* defStr) {
    wchar_t buf[64] = {};
    GetPrivateProfileStringW(L"AntiDeadzone", key, defStr, buf, 64, g_iniPath);
    bool ok = false;
    double val = ParseAsciiDecimal(buf, &ok);
    if (!ok || isnan(val) || isinf(val)) return 0.0f;
    return ClampF((float)val, 0.0f, 100.0f);
}

static void ResolveCentralIniPath(const wchar_t* dllDir, wchar_t* outPath, size_t outCap);
static void InitCentralMeta(const wchar_t* dllDir);
static BOOL     g_centralMetaInit = FALSE;
static wchar_t  g_cachedDataDir[MAX_PATH] = {};
static wchar_t  g_cachedProfilesDir[MAX_PATH] = {};
static uint32_t g_cachedDirHash = 0;

static float DecodeLiveFloat(LONG bits, float hi) {
    float v = 0.0f;
    memcpy(&v, &bits, sizeof(v));
    if (isnan(v) || isinf(v)) return 0.0f;
    return ClampF(v, 0.0f, hi);
}

static bool ReadLivePreviewConfig(AntiDeadzoneConfig* outCfg, float scale) {
    volatile LONG* p = *(volatile LONG* const*)&g_pBlockFlag;
    uint32_t myHash = g_cachedDirHash;
    if (!p || g_hasLiveCfg == 0 || myHash == 0 || (uint32_t)p[3] != myHash) return false;

    for (int attempt = 0; attempt < 4; ++attempt) {
        LONG seq1 = p[2];
        if (seq1 == 0) return false;
        if ((seq1 & 1) != 0) {
            _mm_pause();
            continue;
        }
        _ReadBarrier();
        if ((uint32_t)p[3] != myHash) return false;
        LONG en    = p[4];
        LONG shape = p[5];
        LONG bLAd  = p[6];
        LONG bLBuf = p[7];
        LONG bRAd  = p[8];
        LONG bRBuf = p[9];
        _ReadBarrier();
        if (p[2] == seq1) {
            float lAd  = DecodeLiveFloat(bLAd, 100.0f);
            float lBuf = DecodeLiveFloat(bLBuf, 50.0f);
            float rAd  = DecodeLiveFloat(bRAd, 100.0f);
            float rBuf = DecodeLiveFloat(bRBuf, 50.0f);
            outCfg->enabled     = en ? 1 : 0;
            outCfg->shape       = (shape == SHAPE_CROSS || shape == SHAPE_SQUARE) ? (int)shape : SHAPE_CIRCLE;
            outCfg->leftAntiDz  = (lAd  / 100.0f) * scale;
            outCfg->leftBuffer  = (lBuf / 100.0f) * scale;
            outCfg->rightAntiDz = (rAd  / 100.0f) * scale;
            outCfg->rightBuffer = (rBuf / 100.0f) * scale;
            return true;
        }
    }
    return false;
}

static AntiDeadzoneConfig ReadIniConfigSnapshot() {
    for (int attempt = 0; attempt < 4; ++attempt) {
        LONG s1 = ReadAtomic32(&g_cfgSeq);
        if ((s1 & 1) == 0) {
            _ReadBarrier();
            AntiDeadzoneConfig cfg = g_cfg;
            _ReadBarrier();
            if (ReadAtomic32(&g_cfgSeq) == s1) return cfg;
        }
    }
    AcquireSRWLockShared(&g_cfgLock);
    AntiDeadzoneConfig cfg = g_cfg;
    ReleaseSRWLockShared(&g_cfgLock);
    return cfg;
}

static AntiDeadzoneConfig GetEffectiveConfig() {
    AntiDeadzoneConfig cfg = ReadIniConfigSnapshot();
    ReadLivePreviewConfig(&cfg, 1.0f);
    return cfg;
}

static void ReloadConfigIfNeeded(bool force) {
    LONG curGen = GetSharedConfigGen();
    LONG lastGen = g_lastConfigGen;
    bool genChanged = (curGen >= 0 && curGen != lastGen);
    if (!force && g_iniLoadedOnce != 0) {
        // Zero disk syscalls, zero GetTickCount64, and zero exclusive SRWLOCK on game input thread when shared memory is mapped.
        if (curGen >= 0) {
            if (!genChanged) return;
        } else {
            LONGLONG now = (LONGLONG)GetTickCount64();
            if ((now - ReadAtomic64(&g_lastStatTick)) < 500) return;
        }
    }

    AcquireSRWLockExclusive(&g_cfgLock);
    InterlockedExchange64(&g_lastStatTick, (LONGLONG)GetTickCount64());
    curGen = GetSharedConfigGen();
    genChanged = (curGen >= 0 && curGen != g_lastConfigGen);
    if (g_iniLoadedOnce == 0 && g_dllDir[0]) {
        ResolveCentralIniPath(g_dllDir, g_iniPath, MAX_PATH);
    }
    WIN32_FILE_ATTRIBUTE_DATA fad = {};
    bool exists = (g_iniPath[0] != 0) && GetFileAttributesExW(g_iniPath, GetFileExInfoStandard, &fad);
    if (!exists && g_iniLoadedOnce != 0 && g_dllDir[0]) {
        InitCentralMeta(g_dllDir);
        bool dirChanged = force || genChanged || !g_hasProfilesDirTime;
        if (!dirChanged && g_cachedProfilesDir[0]) {
            WIN32_FILE_ATTRIBUTE_DATA dfad = {};
            if (GetFileAttributesExW(g_cachedProfilesDir, GetFileExInfoStandard, &dfad)) {
                if (dfad.ftLastWriteTime.dwLowDateTime != g_lastProfilesDirTime.dwLowDateTime ||
                    dfad.ftLastWriteTime.dwHighDateTime != g_lastProfilesDirTime.dwHighDateTime) {
                    g_lastProfilesDirTime = dfad.ftLastWriteTime;
                    dirChanged = true;
                }
            }
        }
        if (dirChanged) {
            ResolveCentralIniPath(g_dllDir, g_iniPath, MAX_PATH);
            if (g_cachedProfilesDir[0]) {
                WIN32_FILE_ATTRIBUTE_DATA dfad = {};
                if (GetFileAttributesExW(g_cachedProfilesDir, GetFileExInfoStandard, &dfad)) {
                    g_lastProfilesDirTime = dfad.ftLastWriteTime;
                    g_hasProfilesDirTime = TRUE;
                }
            }
            exists = (g_iniPath[0] != 0) && GetFileAttributesExW(g_iniPath, GetFileExInfoStandard, &fad);
        }
    }
    if (!exists) {
        if (g_iniLoadedOnce == 0 || g_lastFileSize != 0xFFFFFFFE) {
            InterlockedIncrement(&g_cfgSeq);
            g_cfg.enabled     = 0;
            g_cfg.shape       = SHAPE_CIRCLE;
            g_cfg.leftAntiDz  = 0.0f;
            g_cfg.leftBuffer  = 0.0f;
            g_cfg.rightAntiDz = 0.0f;
            g_cfg.rightBuffer = 0.0f;
            g_cfg.logEnabled  = 0;
            InterlockedIncrement(&g_cfgSeq);
            g_lastFileSize    = 0xFFFFFFFE;
        }
        if (curGen >= 0) InterlockedExchange(&g_lastConfigGen, curGen);
        InterlockedExchange(&g_iniLoadedOnce, 1);
        ReleaseSRWLockExclusive(&g_cfgLock);
        return;
    }

    if (force || genChanged || g_iniLoadedOnce == 0 ||
        fad.ftLastWriteTime.dwLowDateTime != g_lastWriteTime.dwLowDateTime ||
        fad.ftLastWriteTime.dwHighDateTime != g_lastWriteTime.dwHighDateTime ||
        fad.nFileSizeLow != g_lastFileSize) {

        g_lastWriteTime = fad.ftLastWriteTime;
        g_lastFileSize  = fad.nFileSizeLow;

        int enabled = (int)GetPrivateProfileIntW(L"AntiDeadzone", L"Enabled", 1, g_iniPath);
        int logEn   = (int)GetPrivateProfileIntW(L"AntiDeadzone", L"Log", 0, g_iniPath);

        wchar_t shapeBuf[32] = {};
        GetPrivateProfileStringW(L"AntiDeadzone", L"Shape", L"circle", shapeBuf, 32, g_iniPath);
        int shape = SHAPE_CIRCLE;
        if (_wcsicmp(shapeBuf, L"cross") == 0) shape = SHAPE_CROSS;
        else if (_wcsicmp(shapeBuf, L"square") == 0) shape = SHAPE_SQUARE;

        float lAd  = ReadIniPercent(L"LeftAntiDeadzone", L"0.0");
        float lBuf = ReadIniPercent(L"LeftBuffer", L"0.0");
        float rAd  = ReadIniPercent(L"RightAntiDeadzone", L"0.0");
        float rBuf = ReadIniPercent(L"RightBuffer", L"0.0");

        int prevLog       = g_cfg.logEnabled;
        InterlockedIncrement(&g_cfgSeq);
        g_cfg.enabled     = enabled ? 1 : 0;
        g_cfg.shape       = shape;
        g_cfg.leftAntiDz  = lAd  / 100.0f;
        g_cfg.leftBuffer  = lBuf / 100.0f;
        g_cfg.rightAntiDz = rAd  / 100.0f;
        g_cfg.rightBuffer = rBuf / 100.0f;
        g_cfg.logEnabled  = logEn ? 1 : 0;
        InterlockedIncrement(&g_cfgSeq);

        if (!prevLog && g_cfg.logEnabled) {
            InterlockedExchange(&g_loggedGpHit, 0);
            InterlockedExchange(&g_loggedRawHit, 0);
        }

        if (g_cfg.logEnabled) {
            wchar_t msg[256];
            _snwprintf_s(msg, _countof(msg), _TRUNCATE,
                         L"[AntiDeadzone.WGI] Loaded config: enabled=%d shape=%s L=%.1f%% (buf %.1f%%) R=%.1f%% (buf %.1f%%)",
                         g_cfg.enabled, shapeBuf, lAd, lBuf, rAd, rBuf);
            WriteLog(msg);
        }
    }
    if (curGen >= 0) InterlockedExchange(&g_lastConfigGen, curGen);
    InterlockedExchange(&g_iniLoadedOnce, 1);
    ReleaseSRWLockExclusive(&g_cfgLock);
}

static double SteamRemapValClampedD(double val, double a, double b, double c, double d) {
    if (a == b) return val >= b ? d : c;
    double cVal = ClampD((val - a) / (b - a), 0.0, 1.0);
    return c + (d - c) * cVal;
}

static void ApplySteamAntiDeadzoneD(double* pX, double* pY, double antiDz, double buffer, int shape) {
    if (antiDz <= 0.0) return;

    double x = ClampD(*pX, -1.0, 1.0);
    double y = ClampD(*pY, -1.0, 1.0);

    if (shape == SHAPE_CIRCLE) {
        double mag = sqrt(x * x + y * y);
        if (mag <= 0.0 || mag < buffer) {
            *pX = 0.0;
            *pY = 0.0;
            return;
        }
        double dirX   = x / mag;
        double dirY   = y / mag;
        double newMag = SteamRemapValClampedD(antiDz + mag, antiDz, antiDz + 1.0, antiDz, 1.0);
        *pX = ClampD(dirX * newMag, -1.0, 1.0);
        *pY = ClampD(dirY * newMag, -1.0, 1.0);
    } else {
        double* axes[2] = { &x, &y };
        double* outs[2] = { pX, pY };
        for (int i = 0; i < 2; ++i) {
            double v = *axes[i];
            if (fabs(v) <= buffer) {
                *outs[i] = 0.0;
                continue;
            }
            double shifted = v;
            if (v < 0.0) shifted -= antiDz;
            else if (v > 0.0) shifted += antiDz;
            bool negative = (shifted < 0.0);
            double newMag = SteamRemapValClampedD(fabs(shifted), antiDz, antiDz + 1.0, antiDz, 1.0);
            if (negative) newMag = -newMag;
            *outs[i] = ClampD(newMag, -1.0, 1.0);
        }
    }
}

// --- Windows.Gaming.Input vtable hooks (multi-vtable for native WGI + overlay wrappers like Steam) ---

typedef HRESULT (STDMETHODCALLTYPE *PFN_GamepadGetCurrentReading)(IGamepad*, GamepadReading*);
typedef HRESULT (STDMETHODCALLTYPE *PFN_RawGetCurrentReading)(
    IRawGameController*, UINT32, boolean*, UINT32, GameControllerSwitchPosition*, UINT32, DOUBLE*, UINT64*);

static const LONG ADZ_MAX_VTBLS = 8;

struct GpHookEntry {
    void** vtbl;
    PFN_GamepadGetCurrentReading orig;
};
struct RawHookEntry {
    void** vtbl;
    PFN_RawGetCurrentReading orig;
};

static SRWLOCK       g_gpHookLock   = SRWLOCK_INIT;
static GpHookEntry   g_gpHooks[ADZ_MAX_VTBLS] = {};
static volatile LONG g_gpHookCount  = 0;

static SRWLOCK       g_rawHookLock  = SRWLOCK_INIT;
static RawHookEntry  g_rawHooks[ADZ_MAX_VTBLS] = {};
static volatile LONG g_rawHookCount = 0;

static __declspec(thread) int g_inWgiHook = 0;

static PFN_GamepadGetCurrentReading FindGamepadOrig(IGamepad* This) {
    if (!This) return NULL;
    void** vtbl = *(void***)This;
    LONG count = ReadAtomic32(&g_gpHookCount);
    if (count >= 1 && g_gpHooks[0].vtbl == vtbl) return g_gpHooks[0].orig;
    for (LONG i = 1; i < count; ++i) {
        if (g_gpHooks[i].vtbl == vtbl) return g_gpHooks[i].orig;
    }
    return count > 0 ? g_gpHooks[0].orig : NULL;
}

static PFN_RawGetCurrentReading FindRawOrig(IRawGameController* This) {
    if (!This) return NULL;
    void** vtbl = *(void***)This;
    LONG count = ReadAtomic32(&g_rawHookCount);
    if (count >= 1 && g_rawHooks[0].vtbl == vtbl) return g_rawHooks[0].orig;
    for (LONG i = 1; i < count; ++i) {
        if (g_rawHooks[i].vtbl == vtbl) return g_rawHooks[i].orig;
    }
    return count > 0 ? g_rawHooks[0].orig : NULL;
}

static PFN_GamepadGetCurrentReading g_gpOuterOrig  = NULL;
static PFN_RawGetCurrentReading     g_rawOuterOrig = NULL;

static void* FollowInlineHook(void* fn) {
    if (!fn) return NULL;
    uint8_t* cur = (uint8_t*)fn;
    void* target = NULL;
    for (int hop = 0; hop < 4; ++hop) {
        if (cur[0] == 0xE9) {
            int32_t rel = 0;
            memcpy(&rel, cur + 1, sizeof(rel));
            target = (void*)(cur + 5 + rel);
            cur = (uint8_t*)target;
        } else if (cur[0] == 0xFF && cur[1] == 0x25) {
#ifdef _WIN64
            int32_t rel = 0;
            memcpy(&rel, cur + 2, sizeof(rel));
            void** slot = (void**)(cur + 6 + rel);
            target = *slot;
#else
            uint32_t addr = 0;
            memcpy(&addr, cur + 2, sizeof(addr));
            target = *(void**)(uintptr_t)addr;
#endif
            if (!target) break;
            cur = (uint8_t*)target;
        } else {
            break;
        }
    }
    return target;
}

static HRESULT ProcessGamepadReading(IGamepad* This, GamepadReading* value, PFN_GamepadGetCurrentReading orig) {
    if (!orig) return E_UNEXPECTED;

    if (g_inWgiHook > 0) {
        return orig(This, value);
    }
    g_inWgiHook++;
    HRESULT hr = orig(This, value);
    g_inWgiHook--;
    if (FAILED(hr) || !value) return hr;

    if (InterlockedCompareExchange(&g_loggedGpHit, 1, 0) == 0) {
        ReloadConfigIfNeeded(false);
        AcquireSRWLockShared(&g_cfgLock);
        int logEn = g_cfg.logEnabled;
        ReleaseSRWLockShared(&g_cfgLock);
        if (logEn) {
            wchar_t msg[256];
            _snwprintf_s(msg, _countof(msg), _TRUNCATE,
                         L"[AntiDeadzone.WGI] IGamepad::GetCurrentReading active! vtbl=0x%p ts=%llu L=(%.3f,%.3f) R=(%.3f,%.3f) btn=0x%X",
                         *(void***)This,
                         (unsigned long long)value->Timestamp,
                         value->LeftThumbstickX, value->LeftThumbstickY,
                         value->RightThumbstickX, value->RightThumbstickY,
                         (unsigned)value->Buttons);
            WriteLog(msg);
        }
    }

    if (value->Timestamp == 0) return hr;

    LONG blockMask = GetOverlayBlockMask();
    if (blockMask & 0x01) {
        value->Buttons          = GamepadButtons_None;
        value->LeftTrigger      = 0.0;
        value->RightTrigger     = 0.0;
        value->LeftThumbstickX  = 0.0;
        value->LeftThumbstickY  = 0.0;
        value->RightThumbstickX = 0.0;
        value->RightThumbstickY = 0.0;
        return hr;
    }
    if (blockMask & 0x02) {
        value->Buttons      = GamepadButtons_None;
        value->LeftTrigger  = 0.0;
        value->RightTrigger = 0.0;
    }

    ReloadConfigIfNeeded(false);
    AntiDeadzoneConfig cfg = GetEffectiveConfig();

    if (!cfg.enabled) return hr;

    // Snap 16-bit unsigned HID center quantization (32768/65535 -> +1.5e-5) to exact 0.0
    // so centered zero-drift sticks never get boosted into diagonal drift when Buffer == 0%.
    if (cfg.leftAntiDz > 0.0f) {
        if (fabs(value->LeftThumbstickX) < 0.0001) value->LeftThumbstickX = 0.0;
        if (fabs(value->LeftThumbstickY) < 0.0001) value->LeftThumbstickY = 0.0;
        ApplySteamAntiDeadzoneD(&value->LeftThumbstickX, &value->LeftThumbstickY, cfg.leftAntiDz, cfg.leftBuffer, cfg.shape);
    }
    if (cfg.rightAntiDz > 0.0f) {
        if (fabs(value->RightThumbstickX) < 0.0001) value->RightThumbstickX = 0.0;
        if (fabs(value->RightThumbstickY) < 0.0001) value->RightThumbstickY = 0.0;
        ApplySteamAntiDeadzoneD(&value->RightThumbstickX, &value->RightThumbstickY, cfg.rightAntiDz, cfg.rightBuffer, cfg.shape);
    }
    return hr;
}

static HRESULT STDMETHODCALLTYPE Hook_GamepadGetCurrentReading(IGamepad* This, GamepadReading* value) {
    return ProcessGamepadReading(This, value, FindGamepadOrig(This));
}

// Secondary entry point used only when an overlay (e.g., Steam's gameoverlayrenderer64.dll)
// inline-hooks Hook_GamepadGetCurrentReading after we patch the vtable. Placing this fresh
// function into the vtable chains cleanly through the overlay's hook without losing ours.
static HRESULT STDMETHODCALLTYPE Hook_GamepadGetCurrentReading_Outer(IGamepad* This, GamepadReading* value) {
    PFN_GamepadGetCurrentReading orig = g_gpOuterOrig;
    if (!orig) orig = FindGamepadOrig(This);
    return ProcessGamepadReading(This, value, orig);
}

static HRESULT ProcessRawReading(
    IRawGameController* This,
    UINT32 buttonArrayLength, boolean* buttonArray,
    UINT32 switchArrayLength, GameControllerSwitchPosition* switchArray,
    UINT32 axisArrayLength, DOUBLE* axisArray,
    UINT64* timestamp,
    PFN_RawGetCurrentReading orig)
{
    if (!orig) return E_UNEXPECTED;

    if (g_inWgiHook > 0) {
        return orig(This, buttonArrayLength, buttonArray, switchArrayLength, switchArray, axisArrayLength, axisArray, timestamp);
    }
    g_inWgiHook++;
    HRESULT hr = orig(This, buttonArrayLength, buttonArray, switchArrayLength, switchArray, axisArrayLength, axisArray, timestamp);
    g_inWgiHook--;
    if (FAILED(hr)) return hr;

    if (InterlockedCompareExchange(&g_loggedRawHit, 1, 0) == 0) {
        ReloadConfigIfNeeded(false);
        AcquireSRWLockShared(&g_cfgLock);
        int logEn = g_cfg.logEnabled;
        ReleaseSRWLockShared(&g_cfgLock);
        if (logEn) {
            wchar_t msg[256];
            _snwprintf_s(msg, _countof(msg), _TRUNCATE,
                         L"[AntiDeadzone.WGI] IRawGameController::GetCurrentReading active! vtbl=0x%p (btns=%u switches=%u axes=%u)",
                         *(void***)This, buttonArrayLength, switchArrayLength, axisArrayLength);
            WriteLog(msg);
        }
    }

    // Never transform uninitialized / unfocused zero-timestamp readings
    if (timestamp && *timestamp == 0) return hr;

    LONG blockMask = GetOverlayBlockMask();
    if (blockMask & 0x01) {
        if (buttonArray) {
            for (UINT32 i = 0; i < buttonArrayLength; ++i) buttonArray[i] = 0;
        }
        if (switchArray) {
            for (UINT32 i = 0; i < switchArrayLength; ++i) switchArray[i] = GameControllerSwitchPosition_Center;
        }
        if (axisArray) {
            for (UINT32 i = 0; i < axisArrayLength && i < 4; ++i) axisArray[i] = 0.5;
            for (UINT32 i = 4; i < axisArrayLength; ++i) axisArray[i] = (axisArrayLength == 5 && i == 4) ? 0.5 : 0.0;
        }
        return hr;
    }
    if (blockMask & 0x02) {
        if (buttonArray) {
            for (UINT32 i = 0; i < buttonArrayLength; ++i) buttonArray[i] = 0;
        }
        if (switchArray) {
            for (UINT32 i = 0; i < switchArrayLength; ++i) switchArray[i] = GameControllerSwitchPosition_Center;
        }
        if (axisArray) {
            for (UINT32 i = 4; i < axisArrayLength; ++i) axisArray[i] = (axisArrayLength == 5 && i == 4) ? 0.5 : 0.0;
        }
    }

    // Apply anti-deadzone on standard XInput/WGI 4+ axis controllers:
    // Axes 0,1 = Left Stick (0..1 centered at 0.5); Axes 2,3 = Right Stick (0..1 centered at 0.5).
    // Snap 16-bit unsigned HID center quantization (32768/65535 = 0.50000763 -> +1.5e-5) to exact 0.0
    // so centered zero-drift sticks never get boosted into diagonal drift when Buffer == 0%.
    if (axisArray && axisArrayLength >= 4) {
        ReloadConfigIfNeeded(false);
        AntiDeadzoneConfig cfg = GetEffectiveConfig();
        if (cfg.enabled) {
            double lx = axisArray[0] * 2.0 - 1.0;
            double ly = axisArray[1] * 2.0 - 1.0;
            if (fabs(lx) < 0.0001) lx = 0.0;
            if (fabs(ly) < 0.0001) ly = 0.0;
            ApplySteamAntiDeadzoneD(&lx, &ly, cfg.leftAntiDz, cfg.leftBuffer, cfg.shape);
            axisArray[0] = ClampD((lx + 1.0) * 0.5, 0.0, 1.0);
            axisArray[1] = ClampD((ly + 1.0) * 0.5, 0.0, 1.0);

            double rx = axisArray[2] * 2.0 - 1.0;
            double ry = axisArray[3] * 2.0 - 1.0;
            if (fabs(rx) < 0.0001) rx = 0.0;
            if (fabs(ry) < 0.0001) ry = 0.0;
            ApplySteamAntiDeadzoneD(&rx, &ry, cfg.rightAntiDz, cfg.rightBuffer, cfg.shape);
            axisArray[2] = ClampD((rx + 1.0) * 0.5, 0.0, 1.0);
            axisArray[3] = ClampD((ry + 1.0) * 0.5, 0.0, 1.0);
        }
    }

    return hr;
}

static HRESULT STDMETHODCALLTYPE Hook_RawGetCurrentReading(
    IRawGameController* This,
    UINT32 buttonArrayLength, boolean* buttonArray,
    UINT32 switchArrayLength, GameControllerSwitchPosition* switchArray,
    UINT32 axisArrayLength, DOUBLE* axisArray,
    UINT64* timestamp)
{
    return ProcessRawReading(This, buttonArrayLength, buttonArray, switchArrayLength, switchArray, axisArrayLength, axisArray, timestamp, FindRawOrig(This));
}

static HRESULT STDMETHODCALLTYPE Hook_RawGetCurrentReading_Outer(
    IRawGameController* This,
    UINT32 buttonArrayLength, boolean* buttonArray,
    UINT32 switchArrayLength, GameControllerSwitchPosition* switchArray,
    UINT32 axisArrayLength, DOUBLE* axisArray,
    UINT64* timestamp)
{
    PFN_RawGetCurrentReading orig = g_rawOuterOrig;
    if (!orig) orig = FindRawOrig(This);
    return ProcessRawReading(This, buttonArrayLength, buttonArray, switchArrayLength, switchArray, axisArrayLength, axisArray, timestamp, orig);
}

static void FormatOwnerName(void* addr, wchar_t* outBuf, size_t outCap) {
    HMODULE hMod = NULL;
    if (GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                           (LPCWSTR)addr, &hMod) && hMod) {
        wchar_t path[MAX_PATH] = {};
        if (GetModuleFileNameW(hMod, path, MAX_PATH) > 0) {
            const wchar_t* base = wcsrchr(path, L'\\');
            base = base ? base + 1 : path;
            uintptr_t rva = (uintptr_t)addr - (uintptr_t)hMod;
            _snwprintf_s(outBuf, outCap, _TRUNCATE, L"%s+0x%IX", base, rva);
            return;
        }
    }
    _snwprintf_s(outBuf, outCap, _TRUNCATE, L"0x%p", addr);
}

static volatile LONG g_deferVtablePatch = 0;
static volatile LONG g_gpHopHijacked    = 0;
static volatile LONG g_rawHopHijacked   = 0;
static void*         g_gpHijackedHop    = NULL;
static void*         g_rawHijackedHop   = NULL;

// If `fn` is inline-hooked via a 2-hop trampoline (e.g. Steam's gameoverlayrenderer64.dll):
//   fn:   E9 rel32 -> hop1
//   hop1: E9 rel32 -> overlayDetour (Steam!0x1800BFF00 / 0x1800BFF60)
// Redirects ONLY hop1's rel32 to `ourHook` (or a nearby FF 25 indirect stub if >2GB away)
// and saves `overlayDetour` into `*outOrig`. Leaves BOTH vtbl[slot] and fn[0..4] untouched,
// so Steam's IsAlreadyHookedByUs() stays TRUE forever and never re-hooks over our function.
static bool TryHijackDetourHop(void* fn, void* ourHook, void** outOrig, void** pSavedHop, volatile LONG* pDoneFlag, const wchar_t* label) {
    if (!fn || !ourHook || !outOrig || !pSavedHop || !pDoneFlag) return false;
    uint8_t* p = (uint8_t*)fn;
    if (p[0] != 0xE9) return false;
    int32_t rel1 = 0;
    memcpy(&rel1, p + 1, sizeof(rel1));
    uint8_t* hop1 = p + 5 + rel1;
    MEMORY_BASIC_INFORMATION mbi = {};
    if (!VirtualQuery(hop1, &mbi, sizeof(mbi)) || mbi.State != MEM_COMMIT ||
        (mbi.Protect & (PAGE_NOACCESS | PAGE_GUARD)) != 0 ||
        ((uintptr_t)hop1 + 5 > (uintptr_t)mbi.BaseAddress + mbi.RegionSize)) {
        return false;
    }
    if (hop1[0] != 0xE9) return false;

    if (*pSavedHop == (void*)hop1 && InterlockedCompareExchange(pDoneFlag, 0, 0) != 0) {
        return true;
    }

    int32_t rel2 = 0;
    memcpy(&rel2, hop1 + 1, sizeof(rel2));
    void* origTarget = (void*)(hop1 + 5 + rel2);
    if (origTarget == ourHook) return true;

    void* jumpDest = ourHook;
    uint8_t* allocStub = NULL;
    intptr_t delta = (intptr_t)jumpDest - (intptr_t)(hop1 + 5);
    if (delta < -0x7FFF0000LL || delta > 0x7FFF0000LL) {
        uintptr_t base = (uintptr_t)hop1 & ~0xFFFFULL;
        uint8_t* stub = NULL;
        for (intptr_t off = 0x10000; off < 0x70000000; off += 0x10000) {
            stub = (uint8_t*)VirtualAlloc((void*)(base + off), 64, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            if (stub) break;
            if (base > (uintptr_t)off) {
                stub = (uint8_t*)VirtualAlloc((void*)(base - off), 64, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
                if (stub) break;
            }
        }
        if (!stub) return false;
#ifdef _WIN64
        stub[0] = 0xFF; stub[1] = 0x25; stub[2] = 0x00; stub[3] = 0x00; stub[4] = 0x00; stub[5] = 0x00;
        memcpy(stub + 6, &ourHook, sizeof(void*));
        const size_t stubLen = 14;
#else
        stub[0] = 0xB8; // mov eax, imm32; jmp eax (x86-safe, never null-derefs!)
        memcpy(stub + 1, &ourHook, sizeof(void*));
        stub[5] = 0xFF; stub[6] = 0xE0;
        const size_t stubLen = 7;
#endif
        DWORD stubProt = 0;
        if (!VirtualProtect(stub, 64, PAGE_EXECUTE_READ, &stubProt)) {
            VirtualFree(stub, 0, MEM_RELEASE);
            return false;
        }
        FlushInstructionCache(GetCurrentProcess(), stub, stubLen);
        allocStub = stub;
        jumpDest = stub;
        delta = (intptr_t)jumpDest - (intptr_t)(hop1 + 5);
        if (delta < -0x7FFF0000LL || delta > 0x7FFF0000LL) {
            VirtualFree(allocStub, 0, MEM_RELEASE);
            return false;
        }
    }

    // Publish original overlay detour BEFORE redirecting hop1 so concurrent threads never see NULL.
    *outOrig = origTarget;
    MemoryBarrier();

    DWORD oldProt = 0;
    if (!VirtualProtect(hop1, 5, PAGE_EXECUTE_READWRITE, &oldProt)) {
        if (allocStub) VirtualFree(allocStub, 0, MEM_RELEASE);
        return false;
    }
    int32_t newRel = (int32_t)delta;
    InterlockedExchange((LONG*)(hop1 + 1), (LONG)newRel);
    VirtualProtect(hop1, 5, oldProt, &oldProt);
    FlushInstructionCache(GetCurrentProcess(), hop1, 5);

    *pSavedHop = (void*)hop1;
    InterlockedExchange(pDoneFlag, 1);
    PinSelfOnce();

    ReloadConfigIfNeeded(false);
    AcquireSRWLockShared(&g_cfgLock);
    int logEn = g_cfg.logEnabled;
    ReleaseSRWLockShared(&g_cfgLock);
    if (logEn) {
        wchar_t owner[128] = {};
        FormatOwnerName(origTarget, owner, 128);
        wchar_t msg[320];
        _snwprintf_s(msg, _countof(msg), _TRUNCATE, L"[AntiDeadzone.WGI] Hijacked %s detour hop 0x%p -> Outer -> %s", label, hop1, owner);
        WriteLog(msg);
    }
    return true;
}

static bool PatchGamepadVtable(IGamepad* gp) {
    if (!gp) return false;
    void** vtbl = *(void***)gp;
    if (!vtbl) return false;

    // Preferred path when Steam Overlay (or another 2-hop inline hooker) has already hooked vtbl[8]:
    // redirect hop1 without touching vtbl[8] or fn[0..4].
    if (TryHijackDetourHop(vtbl[8], (void*)&Hook_GamepadGetCurrentReading_Outer,
                           (void**)&g_gpOuterOrig, &g_gpHijackedHop, &g_gpHopHijacked,
                           L"IGamepad::GetCurrentReading")) {
        return true;
    }
    if (InterlockedCompareExchange(&g_deferVtablePatch, 0, 0) != 0) {
        return false;
    }

    AcquireSRWLockExclusive(&g_gpHookLock);
    LONG curCount = InterlockedCompareExchange(&g_gpHookCount, 0, 0);
    for (LONG i = 0; i < curCount; ++i) {
        if (g_gpHooks[i].vtbl == vtbl) {
            ReleaseSRWLockExclusive(&g_gpHookLock);
            return false;
        }
    }
    if (vtbl[8] == (void*)&Hook_GamepadGetCurrentReading ||
        vtbl[8] == (void*)&Hook_GamepadGetCurrentReading_Outer ||
        curCount >= ADZ_MAX_VTBLS) {
        ReleaseSRWLockExclusive(&g_gpHookLock);
        return false;
    }

    // Publish (vtbl, orig) BEFORE overwriting vtbl[8] so concurrent readers never see NULL.
    LONG idx = curCount;
    void* origAddr = vtbl[8];
    g_gpHooks[idx].vtbl = vtbl;
    g_gpHooks[idx].orig = (PFN_GamepadGetCurrentReading)origAddr;
    InterlockedExchange(&g_gpHookCount, idx + 1);

    DWORD oldProt = 0;
    bool patched = false;
    if (VirtualProtect(&vtbl[8], sizeof(void*), PAGE_READWRITE, &oldProt)) {
        InterlockedExchangePointer(&vtbl[8], (void*)&Hook_GamepadGetCurrentReading);
        VirtualProtect(&vtbl[8], sizeof(void*), oldProt, &oldProt);
        patched = true;
    } else {
        InterlockedExchange(&g_gpHookCount, idx);
        g_gpHooks[idx].vtbl = NULL;
        g_gpHooks[idx].orig = NULL;
    }
    ReleaseSRWLockExclusive(&g_gpHookLock);

    if (patched) {
        PinSelfOnce();
        ReloadConfigIfNeeded(false);
        AcquireSRWLockShared(&g_cfgLock);
        int logEn = g_cfg.logEnabled;
        ReleaseSRWLockShared(&g_cfgLock);
        if (logEn) {
            wchar_t owner[128] = {};
            FormatOwnerName(vtbl, owner, 128);
            wchar_t msg[320];
            _snwprintf_s(msg, _countof(msg), _TRUNCATE, L"[AntiDeadzone.WGI] Patched IGamepad::GetCurrentReading vtable [%ld]: %s", idx, owner);
            WriteLog(msg);
        }
    }
    return patched;
}

static bool PatchRawVtable(IRawGameController* rc) {
    if (!rc) return false;
    void** vtbl = *(void***)rc;
    if (!vtbl) return false;

    if (TryHijackDetourHop(vtbl[13], (void*)&Hook_RawGetCurrentReading_Outer,
                           (void**)&g_rawOuterOrig, &g_rawHijackedHop, &g_rawHopHijacked,
                           L"IRawGameController::GetCurrentReading")) {
        return true;
    }
    if (InterlockedCompareExchange(&g_deferVtablePatch, 0, 0) != 0) {
        return false;
    }

    AcquireSRWLockExclusive(&g_rawHookLock);
    LONG curCount = InterlockedCompareExchange(&g_rawHookCount, 0, 0);
    for (LONG i = 0; i < curCount; ++i) {
        if (g_rawHooks[i].vtbl == vtbl) {
            ReleaseSRWLockExclusive(&g_rawHookLock);
            return false;
        }
    }
    if (vtbl[13] == (void*)&Hook_RawGetCurrentReading ||
        vtbl[13] == (void*)&Hook_RawGetCurrentReading_Outer ||
        curCount >= ADZ_MAX_VTBLS) {
        ReleaseSRWLockExclusive(&g_rawHookLock);
        return false;
    }

    LONG idx = curCount;
    void* origAddr = vtbl[13];
    g_rawHooks[idx].vtbl = vtbl;
    g_rawHooks[idx].orig = (PFN_RawGetCurrentReading)origAddr;
    InterlockedExchange(&g_rawHookCount, idx + 1);

    DWORD oldProt = 0;
    bool patched = false;
    if (VirtualProtect(&vtbl[13], sizeof(void*), PAGE_READWRITE, &oldProt)) {
        InterlockedExchangePointer(&vtbl[13], (void*)&Hook_RawGetCurrentReading);
        VirtualProtect(&vtbl[13], sizeof(void*), oldProt, &oldProt);
        patched = true;
    } else {
        InterlockedExchange(&g_rawHookCount, idx);
        g_rawHooks[idx].vtbl = NULL;
        g_rawHooks[idx].orig = NULL;
    }
    ReleaseSRWLockExclusive(&g_rawHookLock);

    if (patched) {
        PinSelfOnce();
        ReloadConfigIfNeeded(false);
        AcquireSRWLockShared(&g_cfgLock);
        int logEn = g_cfg.logEnabled;
        ReleaseSRWLockShared(&g_cfgLock);
        if (logEn) {
            wchar_t owner[128] = {};
            FormatOwnerName(vtbl, owner, 128);
            wchar_t msg[320];
            _snwprintf_s(msg, _countof(msg), _TRUNCATE, L"[AntiDeadzone.WGI] Patched IRawGameController::GetCurrentReading vtable [%ld]: %s", idx, owner);
            WriteLog(msg);
        }
    }
    return patched;
}

// IAgileObject IID ({94EA2B94-E9CC-49E0-C0FF-EE64CA8F5B90}) so WinRT calls our event handlers free-threaded
static const IID ADZ_IID_IAgileObject =
    { 0x94ea2b94, 0xe9cc, 0x49e0, { 0xc0, 0xff, 0xee, 0x64, 0xca, 0x8f, 0x5b, 0x90 } };

// Forward-declared helper so hot-plugged controllers also patch IGamepad wrappers (e.g., Steam Overlay).
static void TryPatchGamepadFromRaw(IRawGameController* rc);

// Lightweight COM EventHandlers for controllers plugged in after game launch
struct GamepadAddedHandler : public IEventHandler<Gamepad*> {
    ULONG refCount;
    GamepadAddedHandler() : refCount(1) {}
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** ppv) override {
        if (IsEqualIID(riid, IID_IUnknown) ||
            IsEqualIID(riid, __uuidof(IEventHandler<Gamepad*>)) ||
            IsEqualIID(riid, ADZ_IID_IAgileObject)) {
            *ppv = static_cast<IEventHandler<Gamepad*>*>(this);
            AddRef();
            return S_OK;
        }
        *ppv = NULL;
        return E_NOINTERFACE;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return InterlockedIncrement(&refCount); }
    ULONG STDMETHODCALLTYPE Release() override {
        ULONG r = InterlockedDecrement(&refCount);
        if (r == 0) delete this;
        return r;
    }
    HRESULT STDMETHODCALLTYPE Invoke(IInspectable*, IGamepad* args) override {
        if (args) PatchGamepadVtable(args);
        return S_OK;
    }
};

struct RawAddedHandler : public IEventHandler<RawGameController*> {
    ULONG refCount;
    RawAddedHandler() : refCount(1) {}
    HRESULT STDMETHODCALLTYPE QueryInterface(REFIID riid, void** ppv) override {
        if (IsEqualIID(riid, IID_IUnknown) ||
            IsEqualIID(riid, __uuidof(IEventHandler<RawGameController*>)) ||
            IsEqualIID(riid, ADZ_IID_IAgileObject)) {
            *ppv = static_cast<IEventHandler<RawGameController*>*>(this);
            AddRef();
            return S_OK;
        }
        *ppv = NULL;
        return E_NOINTERFACE;
    }
    ULONG STDMETHODCALLTYPE AddRef() override { return InterlockedIncrement(&refCount); }
    ULONG STDMETHODCALLTYPE Release() override {
        ULONG r = InterlockedDecrement(&refCount);
        if (r == 0) delete this;
        return r;
    }
    HRESULT STDMETHODCALLTYPE Invoke(IInspectable*, IRawGameController* args) override {
        if (args) {
            PatchRawVtable(args);
            TryPatchGamepadFromRaw(args);
        }
        return S_OK;
    }
};

// Dynamic WinRT loader (no static dependency on runtimeobject.dll)
typedef HRESULT (WINAPI *PFN_RoInitialize)(RO_INIT_TYPE);
typedef HRESULT (WINAPI *PFN_RoGetActivationFactory)(HSTRING, REFIID, void**);
typedef HRESULT (WINAPI *PFN_WindowsCreateStringReference)(PCWSTR, UINT32, HSTRING_HEADER*, HSTRING*);

// ntdll LdrRegisterDllNotification (Vista+)
typedef struct _ADZ_UNICODE_STRING {
    USHORT Length;
    USHORT MaximumLength;
    PWSTR  Buffer;
} ADZ_UNICODE_STRING;

typedef struct _ADZ_LDR_DLL_LOADED_NOTIFICATION_DATA {
    ULONG                      Flags;
    const ADZ_UNICODE_STRING*  FullDllName;
    const ADZ_UNICODE_STRING*  BaseDllName;
    PVOID                      DllBase;
    ULONG                      SizeOfImage;
} ADZ_LDR_DLL_LOADED_NOTIFICATION_DATA;

typedef union _ADZ_LDR_DLL_NOTIFICATION_DATA {
    ADZ_LDR_DLL_LOADED_NOTIFICATION_DATA Loaded;
} ADZ_LDR_DLL_NOTIFICATION_DATA;

typedef VOID (CALLBACK *PFN_LDR_DLL_NOTIFICATION_FUNCTION)(ULONG, const ADZ_LDR_DLL_NOTIFICATION_DATA*, PVOID);
typedef LONG (NTAPI *PFN_LdrRegisterDllNotification)(ULONG, PFN_LDR_DLL_NOTIFICATION_FUNCTION, PVOID, PVOID*);
typedef LONG (NTAPI *PFN_LdrUnregisterDllNotification)(PVOID);

static HANDLE g_wgiEvent     = NULL;
static HANDLE g_overlayEvent = NULL;
static HANDLE g_psModEvent   = NULL;
static PVOID  g_ldrCookie    = NULL;

static PFN_RoGetActivationFactory       g_pRoGetActFactory = NULL;
static PFN_WindowsCreateStringReference g_pWinCreateStrRef = NULL;
static volatile LONG                    g_gpEventsHooked   = 0;
static volatile LONG                    g_rawEventsHooked  = 0;

static VOID CALLBACK OnDllNotification(ULONG reason, const ADZ_LDR_DLL_NOTIFICATION_DATA* data, PVOID) {
    if (reason != 1 /* LDR_DLL_NOTIFICATION_REASON_LOADED */ || !data || !data->Loaded.BaseDllName) return;
    const ADZ_UNICODE_STRING* bn = data->Loaded.BaseDllName;
    if (!bn->Buffer || bn->Length == 0) return;
    size_t chars = bn->Length / sizeof(wchar_t);
    if (chars == 24 && _wcsnicmp(bn->Buffer, L"Windows.Gaming.Input.dll", 24) == 0) {
        if (g_wgiEvent) SetEvent(g_wgiEvent);
    } else if ((chars == 25 && _wcsnicmp(bn->Buffer, L"gameoverlayrenderer64.dll", 25) == 0) ||
               (chars == 23 && _wcsnicmp(bn->Buffer, L"gameoverlayrenderer.dll", 23) == 0)) {
        if (g_overlayEvent) SetEvent(g_overlayEvent);
    } else if (g_psModEvent) {
        size_t dirLen = wcslen(g_dllDir);
        bool inGameDir = false;
        if (dirLen > 0 && data->Loaded.FullDllName && data->Loaded.FullDllName->Buffer) {
            size_t fullChars = data->Loaded.FullDllName->Length / sizeof(wchar_t);
            if (fullChars > dirLen &&
                _wcsnicmp(data->Loaded.FullDllName->Buffer, g_dllDir, dirLen) == 0 &&
                (data->Loaded.FullDllName->Buffer[dirLen] == L'\\' ||
                 data->Loaded.FullDllName->Buffer[dirLen] == L'/')) {
                inGameDir = true;
            }
        }
        if ((chars == 8  && _wcsnicmp(bn->Buffer, L"SDL2.dll", 8) == 0) ||
            (chars == 8  && _wcsnicmp(bn->Buffer, L"SDL3.dll", 8) == 0) ||
            (chars == 10 && _wcsnicmp(bn->Buffer, L"hidapi.dll", 10) == 0) ||
            (chars == 13 && _wcsnicmp(bn->Buffer, L"libScePad.dll", 13) == 0) ||
            (chars == 17 && _wcsnicmp(bn->Buffer, L"libScePad_x64.dll", 17) == 0) ||
            (chars == 15 && _wcsnicmp(bn->Buffer, L"UnityPlayer.dll", 15) == 0) ||
            inGameDir) {
            SetEvent(g_psModEvent);
        }
    }
}

static bool IsSteamOverlayLoaded() {
    return GetModuleHandleW(L"gameoverlayrenderer64.dll") != NULL ||
           GetModuleHandleW(L"gameoverlayrenderer.dll") != NULL;
}

static void TryPatchGamepadFromRaw(IRawGameController* rc) {
    if (!rc || !g_pRoGetActFactory || !g_pWinCreateStrRef) return;
    IGameController* gc = NULL;
    if (FAILED(rc->QueryInterface(__uuidof(IGameController), (void**)&gc)) || !gc) return;

    const wchar_t* cls = RuntimeClass_Windows_Gaming_Input_Gamepad;
    HSTRING_HEADER hdr = {};
    HSTRING hs = NULL;
    if (SUCCEEDED(g_pWinCreateStrRef(cls, (UINT32)wcslen(cls), &hdr, &hs))) {
        IGamepadStatics2* gpStatics2 = NULL;
        if (SUCCEEDED(g_pRoGetActFactory(hs, __uuidof(IGamepadStatics2), (void**)&gpStatics2)) && gpStatics2) {
            IGamepad* gp = NULL;
            if (SUCCEEDED(gpStatics2->FromGameController(gc, &gp)) && gp) {
                PatchGamepadVtable(gp);
                gp->Release();
            }
            gpStatics2->Release();
        }
    }
    gc->Release();
}

static void ScanAndPatchWgi() {
    if (!g_pRoGetActFactory || !g_pWinCreateStrRef) return;

    // 1. Native/wrapped IGamepadStatics::get_Gamepads
    IGamepad* firstGamepad = NULL;
    {
        const wchar_t* cls = RuntimeClass_Windows_Gaming_Input_Gamepad;
        HSTRING_HEADER hdr = {};
        HSTRING hs = NULL;
        if (SUCCEEDED(g_pWinCreateStrRef(cls, (UINT32)wcslen(cls), &hdr, &hs))) {
            IGamepadStatics* gpStatics = NULL;
            if (SUCCEEDED(g_pRoGetActFactory(hs, __uuidof(IGamepadStatics), (void**)&gpStatics)) && gpStatics) {
                IVectorView<Gamepad*>* list = NULL;
                if (SUCCEEDED(gpStatics->get_Gamepads(&list)) && list) {
                    UINT32 count = 0;
                    list->get_Size(&count);
                    for (UINT32 i = 0; i < count; ++i) {
                        IGamepad* gp = NULL;
                        if (SUCCEEDED(list->GetAt(i, &gp)) && gp) {
                            PatchGamepadVtable(gp);
                            if (!firstGamepad) firstGamepad = gp;
                            else gp->Release();
                        }
                    }
                    list->Release();
                }
                if (InterlockedCompareExchange(&g_gpEventsHooked, 1, 0) == 0) {
                    EventRegistrationToken tok = {};
                    auto* handler = new GamepadAddedHandler();
                    gpStatics->add_GamepadAdded(handler, &tok);
                    handler->Release();
                }
                gpStatics->Release();
            }
        }
    }

    // 2. IRawGameControllerStatics::get_RawGameControllers + FromGameController
    //    Steam's gameoverlayrenderer64.dll wraps IGamepadStatics2::FromGameController
    //    and returns its own IGamepad vtable that reads XInput internally (bypassing both
    //    our xinput1_4.dll proxy and Microsoft's Windows.Gaming.Input.dll!). Calling
    //    FromGameController on the RawGameController returned by RoGetActivationFactory
    //    exposes and patches Steam's wrapper vtable too.
    {
        const wchar_t* cls = RuntimeClass_Windows_Gaming_Input_RawGameController;
        HSTRING_HEADER hdr = {};
        HSTRING hs = NULL;
        if (SUCCEEDED(g_pWinCreateStrRef(cls, (UINT32)wcslen(cls), &hdr, &hs))) {
            IRawGameControllerStatics* rawStatics = NULL;
            if (SUCCEEDED(g_pRoGetActFactory(hs, __uuidof(IRawGameControllerStatics), (void**)&rawStatics)) && rawStatics) {
                if (firstGamepad) {
                    IGameController* gc = NULL;
                    if (SUCCEEDED(firstGamepad->QueryInterface(__uuidof(IGameController), (void**)&gc)) && gc) {
                        IRawGameController* rc = NULL;
                        if (SUCCEEDED(rawStatics->FromGameController(gc, &rc)) && rc) {
                            PatchRawVtable(rc);
                            TryPatchGamepadFromRaw(rc);
                            rc->Release();
                        }
                        gc->Release();
                    }
                }
                IVectorView<RawGameController*>* list = NULL;
                if (SUCCEEDED(rawStatics->get_RawGameControllers(&list)) && list) {
                    UINT32 count = 0;
                    list->get_Size(&count);
                    for (UINT32 i = 0; i < count; ++i) {
                        IRawGameController* rc = NULL;
                        if (SUCCEEDED(list->GetAt(i, &rc)) && rc) {
                            PatchRawVtable(rc);
                            TryPatchGamepadFromRaw(rc);
                            rc->Release();
                        }
                    }
                    list->Release();
                }
                if (InterlockedCompareExchange(&g_rawEventsHooked, 1, 0) == 0) {
                    EventRegistrationToken tok = {};
                    auto* handler = new RawAddedHandler();
                    rawStatics->add_RawGameControllerAdded(handler, &tok);
                    handler->Release();
                }
                rawStatics->Release();
            }
        }
    }
    if (firstGamepad) firstGamepad->Release();
}

static void InitCentralMeta(const wchar_t* dllDir) {
    if (g_centralMetaInit) return;
    g_centralMetaInit = TRUE;
    DWORD cb = sizeof(g_cachedDataDir);
    if (RegGetValueW(HKEY_CURRENT_USER, L"Software\\AntiDeadzone", L"DataDir",
                     RRF_RT_REG_SZ, NULL, g_cachedDataDir, &cb) != ERROR_SUCCESS) {
        g_cachedDataDir[0] = L'\0';
    }
    if (g_cachedDataDir[0]) {
        _snwprintf_s(g_cachedProfilesDir, _countof(g_cachedProfilesDir), _TRUNCATE, L"%s\\profiles", g_cachedDataDir);
        WIN32_FILE_ATTRIBUTE_DATA dfad = {};
        if (GetFileAttributesExW(g_cachedProfilesDir, GetFileExInfoStandard, &dfad)) {
            g_lastProfilesDirTime = dfad.ftLastWriteTime;
            g_hasProfilesDirTime = TRUE;
        }
    }
    wchar_t hashDir[MAX_PATH] = {};
    wcsncpy_s(hashDir, _countof(hashDir), dllDir, _TRUNCATE);
    if (wcsstr(dllDir, L"\\WindowsApps\\") != NULL || wcsstr(dllDir, L"\\windowsapps\\") != NULL) {
        HANDLE hDir = CreateFileW(dllDir, 0, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                                  NULL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, NULL);
        if (hDir != INVALID_HANDLE_VALUE) {
            wchar_t resolved[MAX_PATH] = {};
            DWORD rlen = GetFinalPathNameByHandleW(hDir, resolved, MAX_PATH, FILE_NAME_NORMALIZED | VOLUME_NAME_DOS);
            CloseHandle(hDir);
            if (rlen > 0 && rlen < MAX_PATH) {
                const wchar_t* p = resolved;
                if (wcsncmp(p, L"\\\\?\\", 4) == 0) p += 4;
                wcsncpy_s(hashDir, _countof(hashDir), p, _TRUNCATE);
            }
        }
    }
    size_t len = wcslen(hashDir);
    while (len > 0 && (hashDir[len - 1] == L'\\' || hashDir[len - 1] == L'/')) len--;
    wchar_t lowerDir[MAX_PATH] = {};
    if (len > 0 && len < MAX_PATH) {
        int mapped = LCMapStringEx(LOCALE_NAME_INVARIANT, LCMAP_LOWERCASE, hashDir, (int)len, lowerDir, MAX_PATH - 1, NULL, NULL, 0);
        if (mapped > 0 && mapped < MAX_PATH) {
            lowerDir[mapped] = L'\0';
        } else {
            for (size_t i = 0; i < len; ++i) {
                wchar_t c = hashDir[i];
                if (c >= L'A' && c <= L'Z') c = (wchar_t)(c + 32);
                lowerDir[i] = c;
            }
            lowerDir[len] = L'\0';
        }
        char utf8[MAX_PATH * 3] = {};
        int n = WideCharToMultiByte(CP_UTF8, 0, lowerDir, -1, utf8, sizeof(utf8), NULL, NULL);
        if (n > 1) {
            uint32_t h = 0x811C9DC5u;
            for (int i = 0; i < n - 1; ++i) {
                h ^= (uint8_t)utf8[i];
                h *= 0x01000193u;
            }
            g_cachedDirHash = h;
        }
    }
}

static void ResolveCentralIniPath(const wchar_t* dllDir, wchar_t* outPath, size_t outCap) {
    InitCentralMeta(dllDir);

    if (g_cachedDataDir[0] && g_cachedDirHash != 0) {
        wchar_t pattern[MAX_PATH] = {};
        _snwprintf_s(pattern, _countof(pattern), _TRUNCATE, L"%s\\profiles\\*__%08x.ini", g_cachedDataDir, g_cachedDirHash);
        WIN32_FIND_DATAW fd = {};
        HANDLE hf = FindFirstFileW(pattern, &fd);
        if (hf != INVALID_HANDLE_VALUE) {
            _snwprintf_s(outPath, outCap, _TRUNCATE, L"%s\\profiles\\%s", g_cachedDataDir, fd.cFileName);
            FindClose(hf);
            return;
        }
        wchar_t fallback[MAX_PATH] = {};
        _snwprintf_s(fallback, _countof(fallback), _TRUNCATE, L"%s\\profiles\\game__%08x.ini", g_cachedDataDir, g_cachedDirHash);
        if (GetFileAttributesW(fallback) != INVALID_FILE_ATTRIBUTES) {
            wcsncpy_s(outPath, outCap, fallback, _TRUNCATE);
            return;
        }
        wchar_t localIni[MAX_PATH] = {};
        _snwprintf_s(localIni, _countof(localIni), _TRUNCATE, L"%s\\antideadzone.ini", dllDir);
        if (GetFileAttributesW(localIni) == INVALID_FILE_ATTRIBUTES) {
            wcsncpy_s(outPath, outCap, fallback, _TRUNCATE);
            return;
        }
    }
    _snwprintf_s(outPath, outCap, _TRUNCATE, L"%s\\antideadzone.ini", dllDir);
}

static void EnsureNotInlineHookedOver() {
    void* gpDetour = FollowInlineHook((void*)&Hook_GamepadGetCurrentReading);
    if (gpDetour) {
        g_gpOuterOrig = (PFN_GamepadGetCurrentReading)gpDetour;
        AcquireSRWLockExclusive(&g_gpHookLock);
        bool updatedAny = false;
        LONG gpCount = InterlockedCompareExchange(&g_gpHookCount, 0, 0);
        for (LONG i = 0; i < gpCount; ++i) {
            void** vtbl = g_gpHooks[i].vtbl;
            if (vtbl && vtbl[8] == (void*)&Hook_GamepadGetCurrentReading) {
                DWORD oldProt = 0;
                if (VirtualProtect(&vtbl[8], sizeof(void*), PAGE_READWRITE, &oldProt)) {
                    InterlockedExchangePointer(&vtbl[8], (void*)&Hook_GamepadGetCurrentReading_Outer);
                    VirtualProtect(&vtbl[8], sizeof(void*), oldProt, &oldProt);
                    updatedAny = true;
                }
            }
        }
        ReleaseSRWLockExclusive(&g_gpHookLock);
        if (updatedAny) {
            ReloadConfigIfNeeded(false);
            AcquireSRWLockShared(&g_cfgLock);
            int logEn = g_cfg.logEnabled;
            ReleaseSRWLockShared(&g_cfgLock);
            if (logEn) {
                wchar_t owner[128] = {};
                FormatOwnerName(gpDetour, owner, 128);
                wchar_t msg[320];
                _snwprintf_s(msg, _countof(msg), _TRUNCATE, L"[AntiDeadzone.WGI] Re-chained IGamepad via Outer -> %s", owner);
                WriteLog(msg);
            }
        }
    }

    void* rawDetour = FollowInlineHook((void*)&Hook_RawGetCurrentReading);
    if (rawDetour) {
        g_rawOuterOrig = (PFN_RawGetCurrentReading)rawDetour;
        AcquireSRWLockExclusive(&g_rawHookLock);
        bool updatedAny = false;
        LONG rawCount = InterlockedCompareExchange(&g_rawHookCount, 0, 0);
        for (LONG i = 0; i < rawCount; ++i) {
            void** vtbl = g_rawHooks[i].vtbl;
            if (vtbl && vtbl[13] == (void*)&Hook_RawGetCurrentReading) {
                DWORD oldProt = 0;
                if (VirtualProtect(&vtbl[13], sizeof(void*), PAGE_READWRITE, &oldProt)) {
                    InterlockedExchangePointer(&vtbl[13], (void*)&Hook_RawGetCurrentReading_Outer);
                    VirtualProtect(&vtbl[13], sizeof(void*), oldProt, &oldProt);
                    updatedAny = true;
                }
            }
        }
        ReleaseSRWLockExclusive(&g_rawHookLock);
        if (updatedAny) {
            ReloadConfigIfNeeded(false);
            AcquireSRWLockShared(&g_cfgLock);
            int logEn = g_cfg.logEnabled;
            ReleaseSRWLockShared(&g_cfgLock);
            if (logEn) {
                wchar_t owner[128] = {};
                FormatOwnerName(rawDetour, owner, 128);
                wchar_t msg[320];
                _snwprintf_s(msg, _countof(msg), _TRUNCATE, L"[AntiDeadzone.WGI] Re-chained IRawGameController via Outer -> %s", owner);
                WriteLog(msg);
            }
        }
    }
}

#include "ps_input.h"

static void EnsureVersion();

static void CleanupWgiThreadResources() {
    PVOID cookie = InterlockedExchangePointer(&g_ldrCookie, NULL);
    if (cookie) {
        HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
        if (ntdll) {
            auto unreg = (PFN_LdrUnregisterDllNotification)GetProcAddress(ntdll, "LdrUnregisterDllNotification");
            if (unreg) unreg(cookie);
        }
    }
    HANDLE hWgi = (HANDLE)InterlockedExchangePointer((PVOID*)&g_wgiEvent, NULL);
    if (hWgi) CloseHandle(hWgi);
    HANDLE hOv = (HANDLE)InterlockedExchangePointer((PVOID*)&g_overlayEvent, NULL);
    if (hOv) CloseHandle(hOv);
    HANDLE hPs = (HANDLE)InterlockedExchangePointer((PVOID*)&g_psModEvent, NULL);
    if (hPs) CloseHandle(hPs);
    InterlockedExchange(&g_wgiThreadDone, 1);
}

static DWORD WINAPI WgiHookThread(LPVOID) {
    // Eagerly load version.dll.original (e.g., OptiScaler / ASI loader) even if game never calls GetFileVersionInfo*.
    EnsureVersion();
    ReloadConfigIfNeeded(true);

    // Patch native PlayStation (DualSense / DualSense Edge / DualShock 4) Raw Input & HID IATs immediately
    // so pure PlayStation/SDL games that never load Windows.Gaming.Input.dll work with zero delay.
    PsScanAndPatchLoadedModules();

    if (GetModuleHandleW(L"Windows.Gaming.Input.dll") == NULL) {
        HANDLE waits[2] = {};
        DWORD nWaits = 0;
        if (g_wgiEvent) waits[nWaits++] = g_wgiEvent;
        if (g_psModEvent) waits[nWaits++] = g_psModEvent;
        ULONGLONG startTick = GetTickCount64();
        while (nWaits > 0) {
            ULONGLONG elapsed = GetTickCount64() - startTick;
            if (elapsed >= 30000) break;
            DWORD res = WaitForMultipleObjects(nWaits, waits, FALSE, (DWORD)(30000 - elapsed));
            if (res >= WAIT_OBJECT_0 && res < WAIT_OBJECT_0 + nWaits) {
                if (waits[res - WAIT_OBJECT_0] == g_wgiEvent) {
                    break; // Windows.Gaming.Input.dll loaded
                }
                Sleep(30);
                PsScanAndPatchLoadedModules();
            } else {
                break;
            }
        }
    }

    if (GetModuleHandleW(L"Windows.Gaming.Input.dll") == NULL) {
        PsScanAndPatchLoadedModules();
        // Keep waiting passively (0% CPU) for WGI or late-loaded PlayStation/SDL input DLLs.
        HANDLE waits[2] = {};
        DWORD nWaits = 0;
        if (g_wgiEvent) waits[nWaits++] = g_wgiEvent;
        if (g_psModEvent) waits[nWaits++] = g_psModEvent;
        if (nWaits == 0) {
            CleanupWgiThreadResources();
            return 0;
        }
        while (GetModuleHandleW(L"Windows.Gaming.Input.dll") == NULL) {
            DWORD res = WaitForMultipleObjects(nWaits, waits, FALSE, INFINITE);
            if (res >= WAIT_OBJECT_0 && res < WAIT_OBJECT_0 + nWaits) {
                if (waits[res - WAIT_OBJECT_0] == g_wgiEvent) break;
                Sleep(30);
                PsScanAndPatchLoadedModules();
            } else {
                break;
            }
        }
    }

    // Brief yield so host finishes WinRT startup
    Sleep(100);
    PsScanAndPatchLoadedModules();

    HMODULE hWinrt = LoadLibraryW(L"api-ms-win-core-winrt-l1-1-0.dll");
    HMODULE hStr   = LoadLibraryW(L"api-ms-win-core-winrt-string-l1-1-0.dll");
    if (!hWinrt || !hStr) {
        CleanupWgiThreadResources();
        return 0;
    }

    auto pRoInitialize    = (PFN_RoInitialize)GetProcAddress(hWinrt, "RoInitialize");
    g_pRoGetActFactory    = (PFN_RoGetActivationFactory)GetProcAddress(hWinrt, "RoGetActivationFactory");
    g_pWinCreateStrRef    = (PFN_WindowsCreateStringReference)GetProcAddress(hStr, "WindowsCreateStringReference");
    if (!pRoInitialize || !g_pRoGetActFactory || !g_pWinCreateStrRef) {
        CleanupWgiThreadResources();
        return 0;
    }

    HRESULT hrInit = pRoInitialize(RO_INIT_MULTITHREADED);
    (void)hrInit; // S_OK, S_FALSE, or RPC_E_CHANGED_MODE are all usable

    if (IsSteamOverlayLoaded()) {
        // Let Steam Overlay install its 2-hop inline hook FIRST so we hijack hop1
        // cleanly without ever overwriting vtbl[slot] or triggering IsAlreadyHookedByUs().
        InterlockedExchange(&g_deferVtablePatch, 1);
        for (int attempt = 0; attempt < 16; ++attempt) {
            ScanAndPatchWgi();
            if (InterlockedCompareExchange(&g_gpHopHijacked, 0, 0) != 0 &&
                InterlockedCompareExchange(&g_rawHopHijacked, 0, 0) != 0) {
                break;
            }
            Sleep(attempt < 10 ? 100 : 250);
        }
        // Fallback if Steam Overlay was disabled for this game (no inline hook installed).
        if (InterlockedCompareExchange(&g_gpHopHijacked, 0, 0) == 0 ||
            InterlockedCompareExchange(&g_rawHopHijacked, 0, 0) == 0) {
            InterlockedExchange(&g_deferVtablePatch, 0);
            ScanAndPatchWgi();
            EnsureNotInlineHookedOver();
        }
    } else {
        // Non-Steam game: patch vtables immediately with zero startup delay.
        InterlockedExchange(&g_deferVtablePatch, 0);
        ScanAndPatchWgi();
        EnsureNotInlineHookedOver();

        // Watch up to 30s for a late-loaded Steam Overlay, then exit cleanly so non-Steam games
        // don't keep a sleeping thread and DLL notification alive for the entire session.
        if (g_overlayEvent && WaitForSingleObject(g_overlayEvent, 30000) == WAIT_OBJECT_0) {
            Sleep(350);
            ScanAndPatchWgi();
            EnsureNotInlineHookedOver();
        }
    }

    // Final pass for any PlayStation/SDL input DLL loaded during WGI startup.
    PsScanAndPatchLoadedModules();

    // Unregister DLL notification and close startup event handles now that WGI & Steam Overlay are handled.
    CleanupWgiThreadResources();
    return 0;
}

// --- version.dll proxy forwarding ---

typedef BOOL  (WINAPI *PFN_GetFileVersionInfoA)(LPCSTR, DWORD, DWORD, LPVOID);
typedef BOOL  (WINAPI *PFN_GetFileVersionInfoByHandle)(DWORD, HANDLE, LPVOID*, PUINT);
typedef BOOL  (WINAPI *PFN_GetFileVersionInfoExA)(DWORD, LPCSTR, DWORD, DWORD, LPVOID);
typedef BOOL  (WINAPI *PFN_GetFileVersionInfoExW)(DWORD, LPCWSTR, DWORD, DWORD, LPVOID);
typedef DWORD (WINAPI *PFN_GetFileVersionInfoSizeA)(LPCSTR, LPDWORD);
typedef DWORD (WINAPI *PFN_GetFileVersionInfoSizeExA)(DWORD, LPCSTR, LPDWORD);
typedef DWORD (WINAPI *PFN_GetFileVersionInfoSizeExW)(DWORD, LPCWSTR, LPDWORD);
typedef DWORD (WINAPI *PFN_GetFileVersionInfoSizeW)(LPCWSTR, LPDWORD);
typedef BOOL  (WINAPI *PFN_GetFileVersionInfoW)(LPCWSTR, DWORD, DWORD, LPVOID);
typedef DWORD (WINAPI *PFN_VerFindFileA)(DWORD, LPCSTR, LPCSTR, LPCSTR, LPSTR, PUINT, LPSTR, PUINT);
typedef DWORD (WINAPI *PFN_VerFindFileW)(DWORD, LPCWSTR, LPCWSTR, LPCWSTR, LPWSTR, PUINT, LPWSTR, PUINT);
typedef DWORD (WINAPI *PFN_VerInstallFileA)(DWORD, LPCSTR, LPCSTR, LPCSTR, LPCSTR, LPCSTR, LPSTR, PUINT);
typedef DWORD (WINAPI *PFN_VerInstallFileW)(DWORD, LPCWSTR, LPCWSTR, LPCWSTR, LPCWSTR, LPCWSTR, LPWSTR, PUINT);
typedef BOOL  (WINAPI *PFN_VerQueryValueA)(LPCVOID, LPCSTR, LPVOID*, PUINT);
typedef BOOL  (WINAPI *PFN_VerQueryValueW)(LPCVOID, LPCWSTR, LPVOID*, PUINT);

static INIT_ONCE g_verInit = INIT_ONCE_STATIC_INIT;
static HMODULE   g_realVer = NULL;

static PFN_GetFileVersionInfoA        g_pGFVIA  = NULL;
static PFN_GetFileVersionInfoByHandle g_pGFVIBH = NULL;
static PFN_GetFileVersionInfoExA      g_pGFVIExA = NULL;
static PFN_GetFileVersionInfoExW      g_pGFVIExW = NULL;
static PFN_GetFileVersionInfoSizeA    g_pGFVISA = NULL;
static PFN_GetFileVersionInfoSizeExA  g_pGFVISExA = NULL;
static PFN_GetFileVersionInfoSizeExW  g_pGFVISExW = NULL;
static PFN_GetFileVersionInfoSizeW    g_pGFVISW = NULL;
static PFN_GetFileVersionInfoW        g_pGFVIW  = NULL;
static PFN_VerFindFileA               g_pVFFA   = NULL;
static PFN_VerFindFileW               g_pVFFW   = NULL;
static PFN_VerInstallFileA            g_pVIFA   = NULL;
static PFN_VerInstallFileW            g_pVIFW   = NULL;
static PFN_VerQueryValueA             g_pVQVA   = NULL;
static PFN_VerQueryValueW             g_pVQVW   = NULL;

static FARPROC ResolveVerWithFallback(HMODULE primary, HMODULE fallback, const char* name) {
    FARPROC p = primary ? GetProcAddress(primary, name) : NULL;
    if (!p && fallback && fallback != primary) {
        p = GetProcAddress(fallback, name);
    }
    return p;
}

static BOOL CALLBACK LoadRealVersion(PINIT_ONCE, PVOID, PVOID*) {
    wchar_t candidate[MAX_PATH] = {};
    HMODULE hSysVer = NULL;
    bool usedOriginal = false;
    if (g_dllDir[0]) {
        _snwprintf_s(candidate, _countof(candidate), _TRUNCATE, L"%s\\version.dll.original", g_dllDir);
        WIN32_FILE_ATTRIBUTE_DATA fad = {};
        if (GetFileAttributesExW(candidate, GetFileExInfoStandard, &fad) &&
            (fad.nFileSizeLow > 0 || fad.nFileSizeHigh > 0)) {
            g_realVer = LoadLibraryExW(candidate, NULL, LOAD_WITH_ALTERED_SEARCH_PATH);
            if (!g_realVer) g_realVer = LoadLibraryW(candidate);
            usedOriginal = (g_realVer != NULL);
        }
    }
    if (!g_realVer || usedOriginal) {
        wchar_t sysDir[MAX_PATH] = {};
        if (GetSystemDirectoryW(sysDir, MAX_PATH) > 0) {
            _snwprintf_s(candidate, _countof(candidate), _TRUNCATE, L"%s\\version.dll", sysDir);
            hSysVer = LoadLibraryW(candidate);
            if (!g_realVer) g_realVer = hSysVer;
        }
    }
    if (g_realVer) {
        g_pGFVIA    = (PFN_GetFileVersionInfoA)ResolveVerWithFallback(g_realVer, hSysVer, "GetFileVersionInfoA");
        g_pGFVIBH   = (PFN_GetFileVersionInfoByHandle)ResolveVerWithFallback(g_realVer, hSysVer, "GetFileVersionInfoByHandle");
        g_pGFVIExA  = (PFN_GetFileVersionInfoExA)ResolveVerWithFallback(g_realVer, hSysVer, "GetFileVersionInfoExA");
        g_pGFVIExW  = (PFN_GetFileVersionInfoExW)ResolveVerWithFallback(g_realVer, hSysVer, "GetFileVersionInfoExW");
        g_pGFVISA   = (PFN_GetFileVersionInfoSizeA)ResolveVerWithFallback(g_realVer, hSysVer, "GetFileVersionInfoSizeA");
        g_pGFVISExA = (PFN_GetFileVersionInfoSizeExA)ResolveVerWithFallback(g_realVer, hSysVer, "GetFileVersionInfoSizeExA");
        g_pGFVISExW = (PFN_GetFileVersionInfoSizeExW)ResolveVerWithFallback(g_realVer, hSysVer, "GetFileVersionInfoSizeExW");
        g_pGFVISW   = (PFN_GetFileVersionInfoSizeW)ResolveVerWithFallback(g_realVer, hSysVer, "GetFileVersionInfoSizeW");
        g_pGFVIW    = (PFN_GetFileVersionInfoW)ResolveVerWithFallback(g_realVer, hSysVer, "GetFileVersionInfoW");
        g_pVFFA     = (PFN_VerFindFileA)ResolveVerWithFallback(g_realVer, hSysVer, "VerFindFileA");
        g_pVFFW     = (PFN_VerFindFileW)ResolveVerWithFallback(g_realVer, hSysVer, "VerFindFileW");
        g_pVIFA     = (PFN_VerInstallFileA)ResolveVerWithFallback(g_realVer, hSysVer, "VerInstallFileA");
        g_pVIFW     = (PFN_VerInstallFileW)ResolveVerWithFallback(g_realVer, hSysVer, "VerInstallFileW");
        g_pVQVA     = (PFN_VerQueryValueA)ResolveVerWithFallback(g_realVer, hSysVer, "VerQueryValueA");
        g_pVQVW     = (PFN_VerQueryValueW)ResolveVerWithFallback(g_realVer, hSysVer, "VerQueryValueW");
    }
    return TRUE;
}

static void EnsureVersion() {
    InitOnceExecuteOnce(&g_verInit, LoadRealVersion, NULL, NULL);
}

extern "C" {

BOOL WINAPI GetFileVersionInfoA(LPCSTR a, DWORD b, DWORD c, LPVOID d) {
    EnsureVersion(); return g_pGFVIA ? g_pGFVIA(a, b, c, d) : FALSE;
}
BOOL WINAPI GetFileVersionInfoByHandle(DWORD a, HANDLE b, LPVOID* c, PUINT d) {
    EnsureVersion(); return g_pGFVIBH ? g_pGFVIBH(a, b, c, d) : FALSE;
}
BOOL WINAPI GetFileVersionInfoExA(DWORD a, LPCSTR b, DWORD c, DWORD d, LPVOID e) {
    EnsureVersion(); return g_pGFVIExA ? g_pGFVIExA(a, b, c, d, e) : FALSE;
}
BOOL WINAPI GetFileVersionInfoExW(DWORD a, LPCWSTR b, DWORD c, DWORD d, LPVOID e) {
    EnsureVersion(); return g_pGFVIExW ? g_pGFVIExW(a, b, c, d, e) : FALSE;
}
DWORD WINAPI GetFileVersionInfoSizeA(LPCSTR a, LPDWORD b) {
    EnsureVersion(); return g_pGFVISA ? g_pGFVISA(a, b) : 0;
}
DWORD WINAPI GetFileVersionInfoSizeExA(DWORD a, LPCSTR b, LPDWORD c) {
    EnsureVersion(); return g_pGFVISExA ? g_pGFVISExA(a, b, c) : 0;
}
DWORD WINAPI GetFileVersionInfoSizeExW(DWORD a, LPCWSTR b, LPDWORD c) {
    EnsureVersion(); return g_pGFVISExW ? g_pGFVISExW(a, b, c) : 0;
}
DWORD WINAPI GetFileVersionInfoSizeW(LPCWSTR a, LPDWORD b) {
    EnsureVersion(); return g_pGFVISW ? g_pGFVISW(a, b) : 0;
}
BOOL WINAPI GetFileVersionInfoW(LPCWSTR a, DWORD b, DWORD c, LPVOID d) {
    EnsureVersion(); return g_pGFVIW ? g_pGFVIW(a, b, c, d) : FALSE;
}
DWORD WINAPI VerFindFileA(DWORD a, LPCSTR b, LPCSTR c, LPCSTR d, LPSTR e, PUINT f, LPSTR g, PUINT h) {
    EnsureVersion(); return g_pVFFA ? g_pVFFA(a, b, c, d, e, f, g, h) : 0;
}
DWORD WINAPI VerFindFileW(DWORD a, LPCWSTR b, LPCWSTR c, LPCWSTR d, LPWSTR e, PUINT f, LPWSTR g, PUINT h) {
    EnsureVersion(); return g_pVFFW ? g_pVFFW(a, b, c, d, e, f, g, h) : 0;
}
DWORD WINAPI VerInstallFileA(DWORD a, LPCSTR b, LPCSTR c, LPCSTR d, LPCSTR e, LPCSTR f, LPSTR g, PUINT h) {
    EnsureVersion(); return g_pVIFA ? g_pVIFA(a, b, c, d, e, f, g, h) : 0;
}
DWORD WINAPI VerInstallFileW(DWORD a, LPCWSTR b, LPCWSTR c, LPCWSTR d, LPCWSTR e, LPCWSTR f, LPWSTR g, PUINT h) {
    EnsureVersion(); return g_pVIFW ? g_pVIFW(a, b, c, d, e, f, g, h) : 0;
}
BOOL WINAPI VerQueryValueA(LPCVOID a, LPCSTR b, LPVOID* c, PUINT d) {
    EnsureVersion(); return g_pVQVA ? g_pVQVA(a, b, c, d) : FALSE;
}
BOOL WINAPI VerQueryValueW(LPCVOID a, LPCWSTR b, LPVOID* c, PUINT d) {
    EnsureVersion(); return g_pVQVW ? g_pVQVW(a, b, c, d) : FALSE;
}

} // extern "C"

#ifndef ADZ_TESTS
BOOL APIENTRY DllMain(HMODULE hModule, DWORD reason, LPVOID lpvReserved) {
    if (reason == DLL_PROCESS_ATTACH) {
        DisableThreadLibraryCalls(hModule);
        wchar_t fullPath[MAX_PATH] = {};
        if (GetModuleFileNameW(hModule, fullPath, MAX_PATH) > 0) {
            wchar_t* slash = wcsrchr(fullPath, L'\\');
            if (slash) {
                size_t dirLen = (size_t)(slash - fullPath);
                if (dirLen < MAX_PATH) {
                    wcsncpy_s(g_dllDir, _countof(g_dllDir), fullPath, dirLen);
                    g_dllDir[dirLen] = L'\0';
                }
            }
            if (g_dllDir[0]) {
                _snwprintf_s(g_iniPath, _countof(g_iniPath), _TRUNCATE, L"%s\\antideadzone.ini", g_dllDir);
                _snwprintf_s(g_logPath, _countof(g_logPath), _TRUNCATE, L"%s\\antideadzone.log", g_dllDir);
            }
        }

        // Only attach WGI hooks when not running inside a system tool or our own manager exe
        wchar_t exePath[MAX_PATH] = {};
        GetModuleFileNameW(NULL, exePath, MAX_PATH);
        const wchar_t* exeName = wcsrchr(exePath, L'\\');
        exeName = exeName ? exeName + 1 : exePath;
        if (_wcsicmp(exeName, L"Anti-Deadzone Manager.exe") == 0 ||
            _wcsicmp(exeName, L"AntiDeadzone.exe") == 0 ||
            _wcsicmp(exeName, L"UnityCrashHandler64.exe") == 0 ||
            _wcsicmp(exeName, L"UnityCrashHandler32.exe") == 0) {
            return TRUE;
        }

        g_wgiEvent = CreateEventW(NULL, TRUE, FALSE, NULL);
        g_overlayEvent = CreateEventW(NULL, TRUE, FALSE, NULL);
        g_psModEvent = CreateEventW(NULL, FALSE, FALSE, NULL);
        HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
        if (ntdll) {
            auto reg = (PFN_LdrRegisterDllNotification)GetProcAddress(ntdll, "LdrRegisterDllNotification");
            if (reg) {
                reg(0, OnDllNotification, NULL, &g_ldrCookie);
            }
        }
        if (GetModuleHandleW(L"Windows.Gaming.Input.dll") != NULL && g_wgiEvent) {
            SetEvent(g_wgiEvent);
        }
        if (IsSteamOverlayLoaded() && g_overlayEvent) {
            SetEvent(g_overlayEvent);
        }
        HANDLE hThread = CreateThread(NULL, 0, WgiHookThread, NULL, 0, NULL);
        if (hThread) CloseHandle(hThread);
    } else if (reason == DLL_PROCESS_DETACH && lpvReserved == NULL) {
        PVOID cookie = InterlockedExchangePointer(&g_ldrCookie, NULL);
        if (cookie) {
            HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
            if (ntdll) {
                auto unreg = (PFN_LdrUnregisterDllNotification)GetProcAddress(ntdll, "LdrUnregisterDllNotification");
                if (unreg) unreg(cookie);
            }
        }
        void* view = InterlockedExchangePointer((PVOID*)&g_pBlockFlag, NULL);
        if (view) UnmapViewOfFile(view);
        if (g_hBlockMap) { CloseHandle(g_hBlockMap); g_hBlockMap = NULL; }
        if (InterlockedCompareExchange(&g_wgiThreadDone, 0, 0) != 0) {
            HANDLE hWgi = (HANDLE)InterlockedExchangePointer((PVOID*)&g_wgiEvent, NULL);
            if (hWgi) CloseHandle(hWgi);
            HANDLE hOv = (HANDLE)InterlockedExchangePointer((PVOID*)&g_overlayEvent, NULL);
            if (hOv) CloseHandle(hOv);
            HANDLE hPs = (HANDLE)InterlockedExchangePointer((PVOID*)&g_psModEvent, NULL);
            if (hPs) CloseHandle(hPs);
        }
    }
    return TRUE;
}
#endif
