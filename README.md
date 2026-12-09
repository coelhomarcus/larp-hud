# larp-hud

A tiny, portable performance overlay for Windows. It shows how much of your
computer the **focused application** is using (FPS, CPU, GPU, RAM, VRAM),
right on top of it, and lives in the system tray.

- **Portable**: a single `.exe`. No installer, no dependencies. Open it and it works.
- **Always follows focus**: whatever window is active is what gets measured.
- **Anti-cheat safe**: nothing is injected into or read from the game. It uses
  the same Windows APIs as Task Manager and PresentMon.
- **Lightweight**: written in Rust, ~0.2% of one CPU core while running.

## Usage

1. Download `larp-hud.exe` and run it. An icon appears in the system tray.
2. Press **Ctrl+Shift+F12** (or left-click the tray icon) to cycle modes:

   | Mode | Shows |
   | --- | --- |
   | Off | Nothing |
   | FPS only | `143 FPS` |
   | Compact | FPS, CPU, GPU and RAM of the focused app |
   | Full | App name, FPS with min/max and frame time, app usage, system totals |

3. Right-click the tray icon for position, "Hide from screen capture",
   "Start with Windows" and Exit.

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
mode = "compact"            # off | fps | compact | full
corner = "top_left"         # top_left | top_right | bottom_left | bottom_right
font_size = 14.0            # at 100% display scaling
background_opacity = 0.6    # 0.0 - 1.0
update_interval_ms = 1000   # 250 - 5000
hide_from_capture = false   # hide the overlay from screenshots and streams
```

## How it works

| Metric | Source |
| --- | --- |
| FPS / frame time | ETW present events from DXGI and D3D9 |
| CPU | `GetProcessTimes`, `GetSystemTimes` |
| RAM | `GetProcessMemoryInfo`, `GlobalMemoryStatusEx` |
| GPU / VRAM | Windows GPU performance counters (same as Task Manager), DXGI |

## Building

Requires the Rust stable toolchain (MSVC) on Windows.

```powershell
cargo build --release
```

The portable executable is `target/release/larp-hud.exe`.

## Roadmap

- [ ] FPS for Vulkan / OpenGL games (DxgKrnl ETW events)
- [ ] Frame time graph and 1% lows
- [ ] Aggregate multi-process apps (browsers, launchers)
- [ ] GPU temperature and clocks (NVML / ADLX, loaded dynamically)
- [ ] CPU clock speed
- [ ] Configurable hotkey and colors
- [ ] Per-app profiles

See [AGENTS.md](AGENTS.md) for architecture and contribution rules.
