# AGENTS.md

Guidance for humans and AI agents working on **larp-hud**, a performance
overlay for Windows written in Rust. Read this before changing anything.

## Language

**Everything is written in English**: code, identifiers, comments, docs,
commit messages, branch names, PR titles and descriptions, issues, UI text and
log messages. No exceptions.

## Product constraints (do not break)

1. **One portable `.exe`.** No installer, no runtime DLLs, no extra files
   required to run. Download, double-click, it works.
   - The C runtime is linked statically (`.cargo/config.toml`).
   - Assets (icon, version info) are embedded at build time (`build.rs`).
   - Settings live in `larp-hud.toml` **next to the executable**. Never write
     to `%APPDATA%`, the registry (except the opt-in "Start with Windows" Run
     key) or anywhere else.
   - Missing or unwritable config must never be fatal: fall back to defaults.
2. **Lives in the system tray.** No main window, no console in release builds.
3. **Always tracks the focused application** (`GetForegroundWindow`), ignoring
   larp-hud's own windows.
4. **Must never interfere with anti-cheat.** See the next section; this is the
   most important rule in the project.
5. **Windows only** (Windows 10 1809+ / Windows 11, x86_64 and aarch64).

## Anti-cheat safety rules

Anti-cheat software (EAC, BattlEye, Vanguard, FACEIT, etc.) flags programs
that touch the game process. larp-hud only observes the system from the
outside, the same way Task Manager and PresentMon do.

Allowed:

- `OpenProcess` with **`PROCESS_QUERY_LIMITED_INFORMATION` only**, closed
  immediately after use (see `LimitedHandle` in `src/metrics/process.rs`).
- Performance counters (PDH), `GlobalMemoryStatusEx`, DXGI adapter
  enumeration, `D3DKMTQueryAdapterInfo` (GPU temperature and clock, as Task
  Manager), Toolhelp process snapshots (process names and parents only).
- Reading sensor data that another tool *publishes* for this purpose, such as
  HWiNFO's shared memory (`Global\HWiNFO_SENS_SM2`), read-only.
- **ETW** (Event Tracing for Windows) to observe present events for FPS.
- A separate, click-through, top-most layered window for drawing.

Forbidden (never add, not even behind a flag):

- DLL injection, `CreateRemoteThread`, `SetWindowsHookEx` into other processes,
  hooking `Present`/`SwapBuffers`, or any graphics API interception.
- `PROCESS_VM_READ`, `PROCESS_VM_WRITE`, `PROCESS_VM_OPERATION`,
  `PROCESS_ALL_ACCESS`, `PROCESS_DUP_HANDLE`, or reading/writing another
  process's memory.
- Keeping long-lived handles to the target process.
- Kernel drivers, or loading third-party drivers (e.g. WinRing0) for sensors.
  This is why CPU temperature depends on HWiNFO: Windows exposes no
  user-mode API for it.
- Simulated input or anything that interacts with the game window.

If a feature cannot be built within these rules, it does not ship.

## Architecture

```
src/
├── main.rs            Entry point: single instance, DPI awareness, error box
├── app.rs             Controller: hidden window, message loop, tray menu
├── config.rs          Config + Mode/Corner/Orientation enums, load/save next to the exe
├── tray.rs            Notification-area icon (Shell_NotifyIconW)
├── win.rs             Win32 helpers: UTF-16, single-instance mutex, elevation, autostart
├── overlay/
│   ├── mod.rs         Layered window + Direct2D/DirectWrite renderer, frame graph
│   ├── layout.rs      Snapshot -> Steam-style groups of items (pure, unit-tested)
│   └── monitors.rs    Display enumeration for pinning the overlay to a monitor
└── metrics/
    ├── mod.rs         Snapshot type + sampler thread
    ├── pdh.rs         RAII wrapper over performance counters
    ├── process.rs     Foreground pid, app process group, app CPU / RAM
    ├── system.rs      Whole-PC CPU usage, CPU clocks, system RAM
    ├── gpu.rs         GPU utilization + VRAM (PDH), capacity (DXGI), clock + temperature (D3DKMT)
    ├── sensors.rs     CPU temperature from HWiNFO shared memory
    ├── fps.rs         FPS / frame time / 1% low / per-frame history via ETW present events
    └── demo.rs        Debug-only synthetic data (LARP_HUD_DEMO=1)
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
  window. PDH and ETW objects are created and dropped on this thread.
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
| CPU temperature | HWiNFO shared memory | Only while HWiNFO runs with "Shared Memory Support". Shown as `–℃` otherwise. |
| App GPU %, VRAM | PDH `GPU Engine`, `GPU Process Memory` | Busiest engine, same as Task Manager. VRAM shown as app / installed. |
| GPU temperature | `D3DKMTQueryAdapterInfo(KMTQAITYPE_ADAPTERPERFDATA)` | WDDM 2.5+ drivers, hottest adapter. |
| GPU clock | `D3DKMTQueryAdapterInfo(KMTQAITYPE_NODEPERFDATA)`, node 0 | 3D engine core clock, fastest adapter. The adapter `Power` field is not shown: its unit could not be verified. |
| App RAM | `GetProcessMemoryInfo` working set | Shown as app / installed. |
| Whole-PC CPU % | PDH `Processor Information(_Total)\% Processor Utility` | Only with `system_wide`; capped at 100 like Task Manager. |
| Whole-PC GPU %, VRAM | PDH `GPU Engine` (all pids), `GPU Adapter Memory` | Only with `system_wide`. |
| Whole-PC RAM | `GlobalMemoryStatusEx` | Only with `system_wide`. |

### Visual design

The overlay copies the Steam performance overlay 1:1: one line on a black
bar (opacity configurable), square corners, flush against the screen corner
with no margin, bold colored labels (FPS white, CPU yellow, GPU green, RAM
purple), regular light-grey values, small raised units, thin grey separators
and a green frame graph with min/max labels. Keep it that way; visual changes
need a screenshot in the PR. The optional vertical layout stacks the same
groups one per row instead of separating them with bars.

There are no keyboard shortcuts. A left click on the tray icon toggles the
overlay between Off and the last visible mode (`last_mode`, which is never
Off); a right click opens the menu with every setting. Modes: Off, FPS only, FPS + graph, Benchmark
(FPS, 1% low, frame time, graph), Compact (FPS, CPU usage and
temperature, GPU usage and temperature), Temperatures, Hardware (CPU,
GPU and RAM in detail, no FPS) and Full (everything).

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
  runtime DLL, an installer, or a network connection, and should not bloat the
  binary significantly. `Cargo.lock` is committed (this is a binary crate).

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
`process`, `tray`, `config`, `app`, `build`, `deps`.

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
- Branch names: `<type>/<short-description>`, e.g. `feat/vulkan-fps`.
- `main` must always build. Work on branches and merge through pull requests.

## Build, test, run

```powershell
cargo build --release           # -> target/release/larp-hud.exe (portable)
cargo test                      # unit tests
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

Debug builds keep a console window for `println!`/panic output; release
builds use the Windows GUI subsystem.

Preview the overlay without a game, admin rights or HWiNFO (debug builds
only; the code is compiled out of release builds):

```powershell
$env:LARP_HUD_DEMO = "1"; cargo run
```

Manual checks before a release:

- Launch the release `.exe` from a folder with no other files: tray icon
  appears, overlay shows over the focused window.
- Left click on the tray icon hides the overlay and a second one restores
  the previous mode; right click opens the menu; every mode works.
- Switching focus updates the app name; the overlay follows the focused
  window to another monitor; pinning a monitor in the tray keeps it there.
- Without admin: FPS shows "admin" and the tray offers a restart; with admin,
  FPS appears in a DirectX game in borderless mode.
- Exit from the tray removes the icon and leaves no `larp-hud` process.

## Known limitations

- Exclusive fullscreen games draw above all desktop windows; the overlay
  needs borderless/windowed mode. This is by design (no injection).
- FPS needs administrator rights (ETW real-time session).
- Multi-process apps are grouped by executable name; helpers with a
  different name (e.g. a game started by a launcher) are not included.
- CPU temperature requires HWiNFO with shared memory enabled (see above).
- Frame-generation (DLSS/FSR FG) FPS is not distinguished from rendered FPS.
