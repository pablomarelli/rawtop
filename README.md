# rawtop

Precision terminal system resource monitor for macOS and Linux, written in Rust with native OS collectors and only two dependencies (`ratatui` and `libc`).

![rawtop default Classic layout in Obsidian theme](docs/screenshots/classic-obsidian.png)

## Highlights

- **Native collectors, zero `sysinfo` wrapper**: reads Mach `vm_statistics64`, `sysctl`, IOKit, and BSD `getifaddrs` directly on macOS, and `/proc` (`/proc/stat`, `/proc/meminfo`, `/proc/pressure/memory`, `/proc/diskstats`, `/proc/net/dev`) on Linux.
- **Accurate platform memory accounting**:
  - **macOS**: App, Wired, Compressed (with live compression ratio), Cached, Free, Swap, kernel memory pressure + headroom %, per-process `phys_footprint` (matching Activity Monitor) and RSS, plus Apple Silicon core tiers (`S`/`P`/`E`).
  - **Linux**: Anon, Kernel, Zswap, Cache, Free, Swap, PSI memory pressure (with `MemAvailable` fallback), and per-process RSS and Anon.
- **High-resolution 2x4 Braille telemetry**: right-aligned real-time waves with Y-axis labels and tick marks, dual `%` and nominal RAM axes on the Memory chart, mirrored download/upload Network waves, and 1/8-cell fractional bars.
- **Three layouts, four themes, five focus views**: switch layouts (`l`) and themes (`t`) live with automatic config persistence, or zoom into any subsystem (`1`-`5`). Falls back automatically to a compact split on smaller terminals (down to `44x12`).
- **Script-friendly one-shot mode**: `rawtop --once` (`-1`) prints a single calibrated snapshot and exits.

## Layouts

Press `l` at runtime or pass `--layout <name>` to switch layouts.

### `classic` - btop Classic (default)

Full-width CPU hero with a right-side per-core meter rail on top; Memory, Storage, and Network stacked on the left (56%) beside a tall two-line Process Explorer on the right (44%). Shown at the top of this page.

### `deck` - Oscilloscope Deck

Four equal cross-grid Braille line dashboards (CPU, Memory, Storage, Network) above a full-width single-row Top Processes strip with RSS, RAM share bar, CPU%, and primary memory column.

```bash
rawtop --layout deck
```

![Oscilloscope Deck layout](docs/screenshots/deck-obsidian.png)

### `cockpit` - Pro Split-Cockpit

Asymmetric 58/42 split: live telemetry stack on the left beside the Process Explorer and a live Selected Process Inspector (memory bars, per-process CPU history Braille graph, and executable path) on the right.

```bash
rawtop --layout cockpit
```

![Pro Split-Cockpit layout](docs/screenshots/cockpit-obsidian.png)

## Themes

Press `t` at runtime or pass `--theme <name>` to switch themes. Pass `--transparent` (or set `transparent = true` in `config.toml`) to inherit your terminal background with any theme.

| `obsidian` (default) | `slate` |
| --- | --- |
| ![Obsidian theme](docs/screenshots/classic-obsidian.png) | ![Slate theme](docs/screenshots/classic-slate.png) |
| Deep teal-black (`#090e10`) with mint accents and vertical CPU load gradient. | Deep slate blue (`#101a29`) with cyan, violet, and coral accents. |

| `phosphor` | `terminal` (transparent) |
| --- | --- |
| ![Phosphor theme](docs/screenshots/classic-phosphor.png) | ![Terminal transparent theme](docs/screenshots/classic-terminal.png) |
| Charcoal (`#111516`) with seafoam, warm amber, and rose accents. | Inherits your terminal's own background (`Color::Reset`; shown over `#24273a`). |

## Installation

Requires Rust 1.85+ (Rust 2024 edition) on macOS or Linux.

```bash
cargo install --git https://github.com/pablomarelli/rawtop
```

Or build from source:

```bash
git clone https://github.com/pablomarelli/rawtop.git
cd rawtop
cargo build --release
./target/release/rawtop
```

> **macOS note:** Without elevated privileges, system and root-owned processes restrict `phys_footprint` and thread counts (shown as `restricted`). Run `sudo rawtop` for full process visibility.

## Usage

```text
rawtop [OPTIONS]

OPTIONS:
    -1, --once                  Print one precision snapshot and exit
    -i, --interval <MS>         Refresh interval in ms (200..10000)
    -l, --layout <NAME>         Dashboard layout: classic | deck | cockpit
    -t, --theme <NAME>          Color theme: obsidian | slate | phosphor | terminal
        --transparent           Inherit terminal background
        --init-config           Write default config file if not present
    -h, --help                  Show this help
```

### One-shot snapshot

```bash
rawtop --once
```

```text
rawtop | macbook-pro | macOS 15.4 (arm64) | Apple M4 Pro (12c (8P 4E)) | up 6d 14h 28m | load 2.84 2.41 2.15
CPU:     38.4%  (usr 29.6% · sys 8.8% · idle 61.6%)
Memory: 22.40 GiB / 32.00 GiB (70.0%)  [NORMAL · 58% free]
        App 11.80 GiB · Wired 4.12 GiB · Compressed 6.47 GiB (2.1x) · Cached 6.95 GiB · Free 2.65 GiB · Swap 1.42G/4.00G
Disk:   / (APFS) 418.40 GiB / 926.30 GiB (45.2%)   R 39.9 MiB/s / W 20.4 MiB/s
Net:    en0 (192.168.1.42)   ↓ 2.6 MiB/s / ↑ 829 KiB/s
```

## Keyboard Shortcuts

| Key | Action |
| --- | --- |
| `1` - `5` | Switch view: `1` All, `2` CPU, `3` Memory, `4` I/O & Network, `5` Processes |
| `z` | Toggle zoom on the last focused view |
| `l` | Cycle layout (`classic` -> `deck` -> `cockpit`, saved to config) |
| `t` | Cycle theme (`obsidian` -> `slate` -> `phosphor` -> `terminal`, saved to config) |
| `/` | Filter processes by name, user, or PID (`Enter` apply, `Esc` clear) |
| `m` / `c` / `p` | Sort processes by Memory / CPU / PID (press again to reverse) |
| `r` | Toggle memory column (`footprint`/`rss` on macOS, `rss`/`anon` on Linux) |
| `j` / `k` / `↑` / `↓` | Move process selection (`PgUp`/`PgDn` jump 15, `g`/`G` or `Home`/`End` first/last) |
| `K` | Signal selected process (`y` SIGTERM, `9` SIGKILL, `n`/`Esc` cancel) |
| `Space` | Pause / resume sampling |
| `+` / `=` / `-` | Speed up / slow down refresh interval by 200 ms (`200..10000` ms) |
| `Esc` | Clear active filter, or return from zoomed view to All |
| `q` / `Ctrl+C` | Quit |

## Configuration

Generate the default config at `~/.config/rawtop/config.toml` (or `$XDG_CONFIG_HOME/rawtop/config.toml`):

```bash
rawtop --init-config
```

```toml
layout = "classic"       # classic | deck | cockpit
theme = "obsidian"       # obsidian | slate | phosphor | terminal
transparent = false      # inherit terminal background
interval_ms = 1000       # 200..10000
sort = "mem"             # mem | cpu | pid
mem_mode = "primary"     # primary (footprint/rss) | secondary (rss/anon)

# Optional hex color overrides:
# [colors]
# bg = "#090e10"
# accent = "#48eda0"
# warn = "#ffbd59"
# danger = "#ff5873"
# mem_app = "#5ce0ff"
# mem_wired = "#f18add"
# mem_compressed = "#fae16a"
# mem_cached = "#608ddd"
```
