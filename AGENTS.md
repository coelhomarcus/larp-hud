# AGENTS.md

Guidance for humans and AI agents working on **larp-hud**, a performance
overlay for Windows written in Rust. Read this before changing anything.

## Language

**Everything is written in English**: code, identifiers, comments, docs,
commit messages, branch names, PR titles and descriptions, issues, UI text and
log messages. No exceptions.

## Product constraints (do not break)

1. **Shipped as a setup.** `larp-hud-setup-<version>.exe`, built with Inno
   Setup from `installer/larp-hud.iss` (`installer/build.ps1`). There is no
   portable build anymore.
   - Installs per machine into `Program Files\larp-hud` and needs
     administrator rights, because it also installs the PawnIO driver.
   - Bundles the official, **unmodified** PawnIO setup (version and SHA-256
     pinned in `installer/build.ps1`) and runs it silently when the "CPU
     temperature" task is ticked (default) and PawnIO 2.0.0+ is missing.
     Skipping the task only loses the CPU temperature.
   - "Always run as administrator" (ticked by default) registers a per-user
     scheduled task, `larp-hud-<user>`, with the highest run level. When
     `larp-hud.exe` starts without admin rights it runs that task and exits
     (`win::run_elevated_task`), so FPS and CPU temperature work without a
     UAC prompt, also from "Start with Windows". The task never expires,
     runs on battery and at normal priority; `--from-task` prevents a loop.
   - The uninstaller removes the app, the "Start with Windows" Run value and
     the scheduled tasks.
     It leaves PawnIO (shared with other tools; it has its own entry in
     Installed apps) and the settings.
   - `larp-hud.exe` itself stays one self-contained file: the C runtime is
     linked statically (`.cargo/config.toml`), the icon, version info and
     PawnIO modules are embedded at build time (`build.rs`,
     `include_bytes!`). It loads no DLL of its own, not even `PawnIOLib.dll`:
     it talks to the driver with `DeviceIoControl`.
   - It writes exactly one file: the settings, in
     `%LOCALAPPDATA%\larp-hud\config.toml`, never next to the `.exe`.
     The registry is touched only for the opt-in "Start with Windows" Run
     key. A missing, broken or outdated settings file falls back to the
     defaults (per field) and never stops the app from starting.
2. **Lives in the system tray.** No main window, no console in release builds.
3. **Always tracks the focused application** (`GetForegroundWindow`), ignoring
   larp-hud's own windows.
4. **Never touches the game.** See the next section; this is the most
   important rule in the project.
5. **Windows only** (Windows 10 1809+ / Windows 11). The setup is x64; the
   app also builds for aarch64, without CPU temperature.

## Anti-cheat and kernel access rules

Anti-cheat software (EAC, BattlEye, Vanguard, FACEIT, etc.) flags programs
that touch the game process, and some also flag third-party kernel drivers.
larp-hud observes the system from the outside, the same way Task Manager and
PresentMon do. Its one kernel component is the PawnIO driver, used only to
read the CPU temperature.

### The PawnIO exception

Windows has no user-mode API for CPU temperature: the sensors are Intel
MSRs and AMD SMN registers that only kernel code can read. We accept the
risk of a driver for it, under these conditions:

- **PawnIO only** ([pawnio.eu](https://pawnio.eu), open source, signed, not
  on Microsoft's vulnerable driver blocklist). The driver runs only modules
  signed by its author; larp-hud embeds the official modules from
  [PawnIO.Modules](https://github.com/namazso/PawnIO.Modules) unmodified, in
  `assets/pawnio/` (versions and hashes in its README).
- **Read-only, thermal registers only**, all in `src/metrics/cpu_temp.rs`:
  - Intel (`IntelMSR`): `ioctl_read_msr` on `0x1A2` (TjMax) and `0x1B1`
    (package temperature).
  - AMD Zen (`AMDFamily17`): `ioctl_read_smn` on `0x59800` (Tctl), holding
    the shared `Global\Access_PCI` mutex like other hardware monitors.

  Adding a register means listing it here first, with its source.
- **Optional and fail-safe.** The setup lets the user skip PawnIO. Without
  it, without admin rights or on an unsupported CPU the temperature shows
  `–` and nothing else changes.
- Known risk: FACEIT blocked PawnIO before 2.1.0 (an old certificate); other
  anti-cheats have not been verified. If one blocks it, the answer is to
  uninstall PawnIO, never to hide it.

### Allowed

- `OpenProcess` with **`PROCESS_QUERY_LIMITED_INFORMATION` only**, closed
  immediately after use (see `LimitedHandle` in `src/metrics/process.rs`).
- Performance counters (PDH), `GlobalMemoryStatusEx`, DXGI adapter
  enumeration, `D3DKMTQueryAdapterInfo` (GPU temperature and clock, as Task
  Manager), Toolhelp process snapshots (process names and parents only),
  `CPUID`.
- **ETW** (Event Tracing for Windows) to observe present events for FPS.
- The PawnIO device, within the rules above.
- A separate, click-through, top-most layered window for drawing.

### Forbidden (never add, not even behind a flag)

- DLL injection, `CreateRemoteThread`, `SetWindowsHookEx` into other processes,
  hooking `Present`/`SwapBuffers`, or any graphics API interception.
- `PROCESS_VM_READ`, `PROCESS_VM_WRITE`, `PROCESS_VM_OPERATION`,
  `PROCESS_ALL_ACCESS`, `PROCESS_DUP_HANDLE`, or reading/writing another
  process's memory.
- Keeping long-lived handles to the target process.
- Any write through PawnIO (`ioctl_write_msr`, PCI/SMN/port writes):
  no overclocking, undervolting, fan or power control.
- Custom, modified or unofficial PawnIO modules, and any other kernel driver:
  our own, WinRing0, inpoutx64, or anything on the vulnerable driver
  blocklist.
- Simulated input or anything that interacts with the game window.

If a feature cannot be built within these rules, it does not ship.

## Architecture

```
src/
├── main.rs            Entry point: single instance, DPI awareness, error box
├── app.rs             Controller: hidden window, message loop, tray menu
├── config.rs          Settings (load/save TOML) + Mode/Corner/Orientation enums
├── tray.rs            Notification-area icon (Shell_NotifyIconW)
├── win.rs             Win32 helpers: UTF-16, single-instance mutex, elevation, autostart
├── overlay/
│   ├── mod.rs         Layered window + Direct2D/DirectWrite renderer, placement, frame graph
│   ├── layout.rs      Snapshot -> groups of label + values (pure, unit-tested)
│   ├── preview.rs     Debug-only: renders every mode / layout / size to BMP files
│   └── monitors.rs    Display enumeration for pinning the overlay to a monitor
└── metrics/
    ├── mod.rs         Snapshot type + sampler thread
    ├── pdh.rs         RAII wrapper over performance counters
    ├── process.rs     Foreground pid, app process group, app CPU / RAM
    ├── system.rs      Whole-PC CPU usage, CPU clocks, system RAM
    ├── gpu.rs         GPU utilization + VRAM (PDH), capacity (DXGI), clock + temperature (D3DKMT)
    ├── cpu_temp.rs    CPU temperature through the PawnIO driver (Intel MSR, AMD SMN)
    ├── fps.rs         FPS / frame time / 1% low / per-frame history via ETW present events
    └── demo.rs        Debug-only synthetic data (LARP_HUD_DEMO=1)
assets/pawnio/         Official signed PawnIO modules, embedded in the .exe
installer/
├── larp-hud.iss       Inno Setup script: app, Start menu entry, PawnIO setup
└── build.ps1          Release build + pinned PawnIO download + setup compile
```

### Threading model

- **UI thread** (`app::run`): owns every window, the tray icon and the
  overlay. App state lives in a `thread_local!` `RefCell` accessed only from
  the window procedure through `with_app` (uses `try_borrow_mut`).
  Never hold that borrow across a modal loop (`TrackPopupMenu`, `MessageBox`)
  because messages are re-dispatched inside it.
- **Sampler thread** (`metrics::SamplerThread`): collects all metrics every
  `update_interval_ms`, stores the newest `Snapshot` in an
  `Arc<Mutex<Option<Snapshot>>>` and posts `WM_SNAPSHOT` to the controller
  window. PDH, ETW and PawnIO handles are created and dropped on this thread.
- **ETW thread** (spawned by `ferrisetw`): records present timestamps per
  process into a shared map. Keep its callback tiny and allocation-light.

Data flows one way: `metrics` -> `Snapshot` -> `overlay::layout` -> `overlay`.
`metrics` and `layout` must not depend on UI code.

### How each metric is measured

| Metric | Source | Notes |
| --- | --- | --- |
| FPS, frame time, min/max | ETW: Microsoft-Windows-DXGI (ids 42, 55) and Microsoft-Windows-D3D9 (id 1) per process; fallback Microsoft-Windows-DxgKrnl `Present_Info` (id 184, keyword `Present`) for OpenGL, Vulkan and other APIs | Requires admin or "Performance Log Users". Runtime and kernel events are never mixed for one process. |
| 1% low | Same ETW events | 1000 / nearest-rank 99th-percentile frame time over the last 10 s. |
| Frame graph | Same ETW events | Instantaneous FPS per frame; red = below 70% of the median. |
| App CPU % | `GetProcessTimes` delta / logical CPUs | Share of the whole machine, like Task Manager. |
| App process group | Toolhelp process snapshot | Focused process plus ancestors / descendants with the same executable; app CPU, RAM, GPU and VRAM are summed over them, FPS comes from whichever one presents. |
| CPU clock / `↑` max | PDH `% Processor Performance` x `Processor Frequency` | Average and fastest core. |
| App GPU %, VRAM | PDH `GPU Engine`, `GPU Process Memory` | Busiest engine, same as Task Manager. VRAM shown as app / installed. |
| CPU temperature | PawnIO driver: Intel `IA32_PACKAGE_THERM_STATUS` (0x1B1) below TjMax (0x1A2); AMD Zen `THM_TCON_CUR_TMP` (SMN 0x59800) | Requires admin and PawnIO. Intel needs the package sensor (CPUID 06H EAX bit 6). AMD shows Tctl minus the k10temp Tdie offset (some Zen 1 / Zen+). Older AMD families and ARM show `–`. |
| GPU temperature | `D3DKMTQueryAdapterInfo(KMTQAITYPE_ADAPTERPERFDATA)` | WDDM 2.5+ drivers, hottest adapter. |
| GPU clock | `D3DKMTQueryAdapterInfo(KMTQAITYPE_NODEPERFDATA)`, node 0 | 3D engine core clock, fastest adapter. The adapter `Power` field is not shown: its unit could not be verified. |
| App RAM | `GetProcessMemoryInfo` working set | Shown as app / installed. |
| Whole-PC CPU % | PDH `Processor Information(_Total)\% Processor Utility` | Only with `system_wide`; capped at 100 like Task Manager. |
| Whole-PC GPU %, VRAM | PDH `GPU Engine` (all pids), `GPU Adapter Memory` | Only with `system_wide`. |
| Whole-PC RAM | `GlobalMemoryStatusEx` | Only with `system_wide`. |

### Visual design

The overlay follows the Steam performance overlay: one line on a black bar
(opacity configurable), square corners, flush against the screen corner
with no margin, bold colored labels (FPS white, CPU yellow, GPU green, RAM
purple), light-grey values with supporting numbers (`↓121 ↑165`, graph
min/max) in a dimmer grey, small raised units, thin grey separators and a
green frame graph (line over a faint filled area, slow frames in red).

Harmony rules, all in `src/overlay/mod.rs`:

- `layout.rs` emits content only (groups of a label and fields, no spaces);
  the renderer owns all spacing.
- Every distance comes from one scale in ems (`PADDING_X`, `LABEL_GAP`,
  `FIELD_GAP`, `SEPARATOR_GAP`, ...), so each size is the same design,
  only bigger. Change the scale, not single positions.
- Rows are aligned on the digits' ink (cap height to baseline, read from
  the font), not on the line box, so numbers sit optically centered;
  graphs and separators span the ink plus `OVERHANG`, the same height.
- The vertical layout puts each group on its own row and lines the values
  up in one column after the labels; a label much wider than the others
  (`1% LOW`) pushes only its own row.

Size: `font_size` (tray "Size": Small 12, Normal 14, Large 18, Extra large
24, Huge 32), multiplied by the monitor's Windows display scaling.
Check visual changes with the preview below before committing.

There are no keyboard shortcuts. A left click on the tray icon toggles the
overlay between Off and the last visible mode (`last_mode`, which is never
Off); a right click opens the menu with every setting. Modes: Off, FPS
only, FPS + graph, Benchmark (FPS, 1% low, frame time, graph), Compact
(FPS, CPU and GPU usage and temperatures), Hardware (CPU, GPU and RAM
in detail, no FPS) and Full (everything).

## Code conventions

- Rust 2024 edition, stable toolchain. Use the `windows` crate for Win32; do
  not add `winapi` or C/C++ code.
- `cargo fmt` (config in `rustfmt.toml`, 120 columns) and
  `cargo clippy --all-targets -- -D warnings` must pass.
- **Every `unsafe` block gets a `// SAFETY:` comment** explaining why it is
  sound. Keep unsafe blocks as small as practical.
- Wrap every Win32 resource (handles, GDI objects, menus, PDH queries) in an
  owner type that releases it in `Drop`.
- No `unwrap()`/`expect()` on runtime data (Win32 results, files, counters).
  Degrade gracefully: a missing metric shows `–`, it never crashes the app.
  `expect` is acceptable only for true programmer invariants.
- Keep the UI thread fast: no blocking I/O or counter queries in `wndproc`.
- Put pure logic (parsing, formatting, math) in functions without Win32 calls
  and unit-test it in a `#[cfg(test)] mod tests` in the same file.
- Prefer small modules with one responsibility. Public items get a doc
  comment that says *what* and *why*, not *how*.
- Dependencies: every new crate must justify itself. It must not require a
  runtime DLL or a network connection, and should not bloat the binary
  significantly. Anything the app needs at runtime ships inside the `.exe`
  or the setup. `Cargo.lock` is committed (this is a binary crate).

## Commits and branches

Use **[Conventional Commits](https://www.conventionalcommits.org/)**:

```
<type>(<optional scope>): <imperative summary, lowercase, no period>

<optional body: what and why, wrapped at 72 columns>

<optional footer: BREAKING CHANGE: ..., Closes #123>
```

Types: `feat`, `fix`, `perf`, `refactor`, `docs`, `test`, `build`, `ci`,
`chore`, `style`, `revert`.

Scopes (match the module): `overlay`, `layout`, `metrics`, `fps`, `gpu`,
`cpu-temp`, `process`, `tray`, `config`, `app`, `installer`, `build`,
`deps`.

Examples:

```
feat(fps): report 1% low frame rate
fix(gpu): ignore software adapters when summing VRAM
perf(metrics): reuse the PDH buffer between samples
docs: explain why FPS needs administrator rights
```

Rules:

- One logical change per commit; the build and tests pass at every commit.
- Summary line at most 72 characters, imperative mood ("add", not "added").
- Breaking changes (config format, hotkeys, behavior) use `!` after the type
  or a `BREAKING CHANGE:` footer.
- Commit directly on `main`; do not create branches or pull requests.
  `main` must always build.
- Push only when the maintainer asks for it.

## Build, test, run

```powershell
cargo build --release           # -> target/release/larp-hud.exe
cargo test                      # unit tests
cargo clippy --all-targets -- -D warnings
cargo fmt --check
.\installer\build.ps1           # -> target/installer/larp-hud-setup-<version>.exe
```

`build.ps1` needs [Inno Setup 6](https://jrsoftware.org/isinfo.php) and
downloads the PawnIO setup once (hash-checked). CI builds the same setup on
every push.

Debug builds keep a console window for `println!`/panic output; release
builds use the Windows GUI subsystem.

Preview the overlay without a game or admin rights (debug builds
only; the code is compiled out of release builds):

```powershell
$env:LARP_HUD_DEMO = "1"; cargo run
```

Render every mode, layout and size (at 100% and 150% scaling) with sample
data into BMP files, without showing a window:

```powershell
$env:LARP_HUD_PREVIEW = "$env:TEMP\larp-hud-preview"; cargo run
```

Manual checks before a release:

- Run the setup on a clean Windows: it installs PawnIO, the Start menu
  entry works, the tray icon appears and the overlay shows over the focused
  window. Re-running it over an older version upgrades in place.
- Left click on the tray icon hides the overlay and a second one restores
  the previous mode; right click opens the menu; every mode works.
- Switching focus updates the app name; the overlay follows the focused
  window to another monitor; pinning a monitor in the tray keeps it there.
- Without admin: FPS shows "admin", CPU temperature shows `–` and the tray
  offers a restart; with admin, FPS appears in a DirectX game in borderless
  mode and the CPU temperature matches HWiNFO / Ryzen Master (Intel and AMD).
- With "Always run as administrator": the Start menu entry, the post-setup
  launch and "Start with Windows" open larp-hud elevated with no UAC prompt.
  Without it: larp-hud starts without admin rights, as before.
- Setup with the PawnIO task unticked: everything works except the CPU
  temperature.
- Exit from the tray removes the icon and leaves no `larp-hud` process.
- Uninstall removes the app, its Run value and scheduled task, and keeps
  PawnIO.

## Known limitations

- Exclusive fullscreen games draw above all desktop windows; the overlay
  needs borderless/windowed mode. This is by design (no injection).
- FPS and CPU temperature need administrator rights (ETW real-time session,
  PawnIO device ACL).
- Multi-process apps are grouped by executable name; helpers with a
  different name (e.g. a game started by a launcher) are not included.
- CPU temperature needs the PawnIO driver; some anti-cheats may object to
  it (see the rules above). Supported: Intel with a package sensor (Sandy
  Bridge and newer) and AMD Zen 1-5. Not supported: older AMD, ARM.
- Frame-generation (DLSS/FSR FG) FPS is not distinguished from rendered FPS.
