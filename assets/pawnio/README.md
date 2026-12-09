# PawnIO modules

Official, signed [PawnIO](https://pawnio.eu) modules embedded into
`larp-hud.exe` by `src/metrics/cpu_temp.rs`. The PawnIO driver refuses any
module not signed by its author, so these files cannot be rebuilt from
source; take them unmodified from a release of
[namazso/PawnIO.Modules](https://github.com/namazso/PawnIO.Modules/releases).

| File | Used for | Functions larp-hud calls |
| --- | --- | --- |
| `IntelMSR.bin` | Intel CPUs | `ioctl_read_msr` on 0x1A2 (TjMax) and 0x1B1 (package temperature) |
| `AMDFamily17.bin` | AMD Zen 1-5 (families 17h-1Ah) | `ioctl_read_smn` on 0x59800 (Tctl) |

- Release: [0.2.12](https://github.com/namazso/PawnIO.Modules/releases/tag/0.2.12)
  (`release_0_2_12.zip`)
- License: LGPL-2.1-or-later, see `COPYING` (source in the repository above)

SHA-256:

```
IntelMSR.bin     30a5a302283de1e080dfee99e686eca91d7e53e911095cb91a320fb961f1ce12
AMDFamily17.bin  dae74615761b78bdf064dfb3e136252ddcc6fc727d88f14738d0e5800d427a91
```
