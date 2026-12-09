# larp-hud

A Steam-style performance overlay for Windows. It shows FPS, CPU, GPU, RAM
and VRAM for the window in focus, and lives in the system tray.

- **Portable**: one `.exe`, no installer. Settings are saved to
  `%LOCALAPPDATA%\larp-hud\config.toml`; delete that folder to reset them.
- **Follows focus**: always measures the active window.
- **Anti-cheat safe**: never touches the game; uses the same APIs as Task Manager.

## Usage

Run `larp-hud.exe`. **Left-click** the tray icon to show / hide the overlay,
**right-click** for settings (mode, layout, monitor, corner, opacity,
whole-PC usage, start with Windows).

| Mode | Shows |
| --- | --- |
| FPS only | `143` |
| FPS + graph | `FPS 64 ↓56 ↑69 │ graph` |
| Benchmark | `FPS 143 ↓121 ↑165 │ 1% LOW 98 │ 6.99ms │ graph` |
| Compact | `FPS 65 ↓59 ↑69 │ CPU 28% │ GPU 60% 57℃` |
| Hardware | `CPU 27% 4.18/↑4.30GHz │ GPU 58% 2.61GHz 57℃ 3.4/8.0GB │ RAM 2.1/31.9GB` |
| Full | everything above |

`↓` / `↑` are the lowest / highest FPS of the last 10 s. `1% LOW` is the frame
rate 99% of frames beat, which drops when the game stutters.

## Good to know

- **FPS needs admin.** Windows only allows FPS tracing (ETW) for
  administrators; the tray offers a restart as admin.
- **Use borderless or windowed mode.** Exclusive fullscreen draws over every
  window, and getting above it would mean hooking the game.
- **No CPU temperature.** Windows has no API for it: reading it needs a kernel
  driver (Steam installs one). Drivers are what anti-cheats flag, so larp-hud
  doesn't use one.

## Build

```powershell
cargo build --release   # target/release/larp-hud.exe
```

## Roadmap

- [ ] GPU power draw
- [ ] Configurable hotkey and colors

Architecture and contribution rules: [AGENTS.md](AGENTS.md).
