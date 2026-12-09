# larp-hud

A tiny, portable performance overlay for Windows, styled after the Steam
performance overlay. It shows how much of your computer the **focused
application** is using (FPS, CPU, GPU, RAM, VRAM, temperatures), right on top
of it, and lives in the system tray.

- **Portable**: a single `.exe`. No installer, no dependencies. Open it and it works.
- **Always follows focus**: whatever window is active is what gets measured.
- **Anti-cheat safe**: nothing is injected into or read from the game. It uses
  the same Windows APIs as Task Manager and PresentMon.
- **Lightweight**: written in Rust, ~0.2% of one CPU core while running.

## Usage

1. Download `larp-hud.exe` and run it. An icon appears in the system tray.
2. **Left-click** the tray icon to hide or show the overlay (it comes back in
   the mode you last used). **Right-click** it and pick a **Mode**:

   | Mode | Shows |
   | --- | --- |
   | Off | Nothing |
   | FPS only | `143` |
   | FPS + graph | `FPS 64 ↓56 ↑69 │ frame graph` |
   | Benchmark | `FPS 143 ↓121 ↑165 │ 1% LOW 98 │ 6.99ms │ frame graph` |
   | Compact | `FPS 65 ↓59 ↑69 │ CPU 28% 61℃ │ GPU 60% 57℃` |
   | Temperatures | `CPU 61℃ │ GPU 57℃` |
   | Hardware | `CPU 27% 4.18/↑4.30GHz 61℃ │ GPU 58% 2.61GHz 57℃ 3.4/15.7GB │ RAM 2.1/31.9GB` |
   | Full | `FPS 57 ↓44 ↑69 1% LOW 38 │ graph │ CPU 27% 4.18/↑4.30GHz 61℃ │ GPU 58% 2.61GHz 57℃ 3.4/15.7GB │ RAM 2.1/31.9GB` |

   - `↓` / `↑`: lowest / highest FPS over the last 10 seconds.
   - `1% LOW`: the frame rate 99% of the frames of the last 10 seconds beat;
     it drops on stutter even when the average looks fine.
   - `CPU 27%`: the app's share of the whole CPU, like Task Manager.
   - GPU %, VRAM and RAM belong to the focused app (all of its processes, for
     browsers and launchers); clocks, temperatures and totals are
     system-wide.
   - Tick **Whole PC usage** in the tray menu to show CPU, GPU, VRAM and RAM
     for the entire machine instead. FPS always belongs to the focused app.

3. The right-click menu also has **Layout** (one horizontal line, or one group per
   row), **Monitor** (follow the focused window, or pin the overlay to one
   display), position (any screen corner), background opacity,
   "Hide from screen capture", "Start with Windows" and Exit.

### CPU temperature needs HWiNFO

Windows has no API for real CPU temperatures; reading them needs a kernel
driver, which larp-hud refuses to load (it is exactly what anti-cheats flag).
Run [HWiNFO](https://www.hwinfo.com/) in sensors mode with
**Settings > Shared Memory Support** enabled and the CPU temperature appears
automatically; until then it shows as `–℃` and the tray menu links to the
HWiNFO download. GPU temperature works out of the box.

### FPS needs administrator rights

Frame rate is measured with Event Tracing for Windows (ETW), which Windows
only allows for administrators (or members of the "Performance Log Users"
group). Without it, everything except FPS works and the tray menu offers
**Restart as administrator**.

### Fullscreen games

The overlay is a normal window drawn above the game, so it works with
**borderless / windowed** games. Exclusive fullscreen draws over everything,
and showing an overlay there would require hooking the game, which larp-hud
deliberately never does.

## Settings

Settings are saved to `larp-hud.toml` next to the executable:

```toml
mode = "compact"            # off | fps | graph | benchmark | compact | temperatures | hardware | full
last_mode = "compact"       # restored by a left click on the tray icon (never off)
corner = "top_left"         # top_left | top_right | bottom_left | bottom_right
orientation = "horizontal"  # horizontal | vertical (one group per row)
font_size = 14.0            # at 100% display scaling
background_opacity = 0.9    # 0.0 - 1.0 (also in the tray menu)
update_interval_ms = 1000   # 250 - 5000
hide_from_capture = false   # hide the overlay from screenshots and streams
system_wide = false         # whole-PC usage instead of the focused app
# monitor = '\\.\DISPLAY2'  # pin to a display; omit to follow the focused window
```

## How it works

| Metric | Source |
| --- | --- |
| FPS / frame graph | ETW present events from DXGI and D3D9, or the graphics kernel for OpenGL / Vulkan |
| CPU usage / clocks | `GetProcessTimes` (app), processor performance counters (whole PC, clocks) |
| RAM | `GetProcessMemoryInfo`, `GlobalMemoryStatusEx` |
| GPU / VRAM | Windows GPU performance counters (same as Task Manager), DXGI |
| GPU temperature / clock | WDDM adapter performance data (same as Task Manager) |
| CPU temperature | HWiNFO shared memory, if running |

## Building

Requires the Rust stable toolchain (MSVC) on Windows.

```powershell
cargo build --release
```

The portable executable is `target/release/larp-hud.exe`.

## Roadmap

- [x] 1% lows
- [x] Aggregate multi-process apps (browsers, launchers)
- [x] GPU clock
- [x] Whole-PC usage toggle
- [x] Choose the monitor (or follow the focused window)
- [x] Benchmark, Temperatures and Hardware modes; vertical layout
- [ ] GPU power draw (the driver value's unit is not verified yet)
- [ ] Configurable hotkey and colors

See [AGENTS.md](AGENTS.md) for architecture and contribution rules.
