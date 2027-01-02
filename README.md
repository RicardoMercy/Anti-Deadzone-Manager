<h1><img src="docs/logo.png" alt="" width="30" height="30" align="absmiddle" /> Anti-Deadzone Manager</h1>

Eliminate oversized controller deadzones in any PC game — without Steam Input, GPU hooks, or background overhead.

Anti-Deadzone Manager deploys lightweight per-game **XInput**, **Windows.Gaming.Input**, native **DualSense / DualSense Edge / DualShock 4 (USB & Bluetooth)**, and **DirectInput 8** proxies that apply Steam Input's exact **Anti-Deadzone** and **Buffer** math in real time, paired with a controller-friendly in-game overlay.

<p align="center">
  <img src="docs/in-game-overlay.jpg" alt="In-game overlay" width="840" />
</p>

<p align="center">
  <img src="docs/main-window.png" alt="Main window" width="460" />
</p>

## Key Features

- **Universal Controller API Coverage** — Per-game proxies for **XInput** (`xinput1_4.dll`, `xinput1_3.dll`, and exact-ordinal `xinput9_1_0.dll`), **Windows.Gaming.Input** (`version.dll`), native **PlayStation HID & Raw Input** (DualSense, DualSense Edge & DualShock 4 over USB & Bluetooth with automatic CRC-32 updates inside `version.dll`), and **DirectInput 8** (`dinput8.dll` with Sony & Xbox/generic layouts, racing-wheel/HOTAS exclusion, and mod-loader chaining via `dinput8.dll.original` / `dinput8_orig.dll`).
- **Per-Game Live Tuning** — Adjust Left & Right stick **Anti-DZ** and **Buffer** live in-game with instant hot-reload (`0 ms`), switch between **Circle** and **Cross / Square** anti-deadzone shapes from the overlay header, keep per-game saved profiles, and use unified **`Y` / `△`** Reset & Undo.
- **In-Game Overlay (SDR & HDR)** — Independent **keyboard** (`Ctrl + Alt + D` by default) and **controller** toggle shortcuts work side by side (controller toggle is unbound by default to avoid game conflicts and can be bound to any button combo such as `LB + RB` / `L1 + R1` in the Controls tab). Supports both **XInput** and native **DualSense / DualSense Edge / DualShock 4 (USB & Bluetooth)** navigation — automatically switching monochrome centered button-badge prompts (`✕`, `○`, `☐`, `△`, `L1/R1`, `L2/R2`, `Options`, `Create`/`Share`) in a compact single-row footer. Navigate the 2D stick grid with D-Pad (`A`/`✕` edits a slider, `B`/`○` closes immediately) while keeping analog sticks live to feel changes immediately, reposition anywhere with **Move Mode**, resize live (`60%–160%`), and tune native **FP16 scRGB HDR** brightness (`53–1003 nits`).
- **Zero Performance Impact** — Native Rust & C++ with no DirectX/Vulkan/OpenGL injection, no active game hooks, minimal idle RAM in tray, and zero impact on 1% / 0.1% lows.
- **Game Library, Sorting & Bulk Actions** — Add any game `.exe` manually with **`+`** or sync with **[RHI](https://github.com/RankFTW/RHI)** (with optional auto-install). Includes instant fuzzy search, sorting (`Name`, `Installed / Uninstalled games first`, and `Last played` when synced with RHI), multi-select (Ctrl, Shift, or click-drag) for bulk **Install**, **Uninstall**, or **Remove**, and configurable saved-profile handling on remove (`Ask` / `Keep` / `Delete`).
- **Anti-Cheat Protection** — Automatically flags and skips protected games so proxy DLLs are never installed by accident.
- **Fast In-App Updates** — Quietly checks for updates when you open the app (every 12h) and updates both the manager and proxy DLLs in-place with a live progress bar.

## Install & Usage

1. Download **`Anti-Deadzone-Manager-Setup.exe`** from the [latest release](https://github.com/RicardoMercy/Anti-Deadzone-Manager/releases/latest).
2. Run Setup and choose your install folder.
3. Click **`+`** to add a game (or sync with [RHI](https://github.com/RankFTW/RHI)), click the shortcut pill at the top or open the **Controls** tab to customize your keyboard/controller overlay toggles, and launch your game in **Borderless** mode to use the in-game overlay.

## Update & Uninstall

- **Update:** Open **Settings → Check for updates** (or click **Update now** when notified).
- **Uninstall:** Use Windows **Apps & Features** or run Setup → **Uninstall**. Choose to keep your saved game profiles or remove every file with zero trace.

## Build from Source

Requires Windows with the **Rust** toolchain (`x86_64-pc-windows-msvc`) and **Visual Studio C++ Build Tools** (x64 & x86):

```powershell
.\build-release.ps1
```

## Credits

- **[RHI (ReShade HDR Installer)](https://github.com/RankFTW/RHI)** by **RankFTW** — inspired the **DirectInput 8** (`dinput8.dll`), native **DualSense / DualShock 4** HID & Raw Input, and exact **`xinput9_1_0.dll`** ordinal additions in `v1.1.0` (originally built as extensions on top of Anti-Deadzone Manager in `RHI.AntiDeadzone`, then cleanly re-implemented and hardened here).
