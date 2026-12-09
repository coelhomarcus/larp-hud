# larp-hud

A Steam-style performance overlay for Windows. It shows FPS, CPU, GPU, RAM,
VRAM and temperatures for the window in focus, and lives in the system tray.

- **Simple setup**: run `larp-hud-setup-<version>.exe`. Settings are saved to
  `%LOCALAPPDATA%\larp-hud\config.toml`; delete that folder to reset them.
- **Follows focus**: always measures the active window.
- **Never touches the game**: same APIs as Task Manager, plus the signed
  [PawnIO](https://pawnio.eu) driver for the CPU temperature (optional).

## Usage

Run `larp-hud.exe`. **Left-click** the tray icon to show / hide the overlay,
**right-click** for settings (mode, layout, size, monitor, corner, opacity,
whole-PC usage, start with Windows). Use **Size** to make the text bigger on
a 4K monitor or when you sit far from the screen.

| Mode | Shows |
| --- | --- |
| FPS only | `143` |
| FPS + graph | `FPS 64 ↓56 ↑69 │ graph` |
| Benchmark | `FPS 143 ↓121 ↑165 │ 1% LOW 98 │ 6.99ms │ graph` |
| Compact | `FPS 65 ↓59 ↑69 │ CPU 28% 62℃ │ GPU 60% 57℃` |
| Hardware | `CPU 27% 4.18/↑4.30GHz 62℃ │ GPU 58% 2.61GHz 57℃ 3.4/8.0GB │ RAM 2.1/31.9GB` |
| Full | everything above |

`↓` / `↑` are the lowest / highest FPS of the last 10 s. `1% LOW` is the frame
rate 99% of frames beat, which drops when the game stutters.

## Good to know

- **FPS and CPU temperature need admin.** Windows only allows FPS tracing
  (ETW) and the PawnIO driver for administrators. Keep "Always run as
  administrator" ticked in the setup and larp-hud starts elevated without a
  UAC prompt; otherwise the tray offers a restart as admin.
- **Use borderless or windowed mode.** Exclusive fullscreen draws over every
  window, and getting above it would mean hooking the game.
- **CPU temperature uses a driver.** Windows has no API for it, so the setup
  installs [PawnIO](https://pawnio.eu), a signed open-source driver also used
  by LibreHardwareMonitor and FanControl. larp-hud only reads the thermal
  sensors through it. Some anti-cheats may object to third-party drivers:
  untick PawnIO in the setup (or uninstall it) and the temperature shows `–`.
  Supported: Intel (2011+) and AMD Ryzen.

## Build

```powershell
cargo build --release    # target/release/larp-hud.exe
.\installer\build.ps1    # target/installer/larp-hud-setup-<version>.exe (needs Inno Setup 6)
```

## Roadmap

- [ ] GPU power draw
- [ ] Configurable hotkey and colors

Architecture and contribution rules: [AGENTS.md](AGENTS.md).
